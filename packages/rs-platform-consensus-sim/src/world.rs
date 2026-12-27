//! A made-up network: quorums whose keys are known, an application, and the messages other
//! validators could send.

use std::collections::BTreeMap;
use std::sync::Arc;

use platform_consensus::machine::Witnessed;
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    ExecTxResult, ExtendVoteExtension, RequestExtendVote, RequestFinalizeBlock,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, TxRecord, ValidatorSetUpdate,
};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::types::VoteExtensionType;
use platform_consensus::proto::version::Consensus;
use platform_consensus::{
    digest, is_envelope, quorum_params, Block, BlockId, Bls, ChainState, Changes, Commit,
    ConsensusError, ConsensusParams, Outcome, PartSet, QuorumKey, SignItem, SignatureScheme, Time,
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

/// A secret key, or a stand-in for one.
#[derive(Clone)]
enum Key {
    Real(QuorumKey),
    Pretend([u8; 48]),
}

impl Key {
    fn public_key(&self) -> [u8; 48] {
        match self {
            Self::Real(key) => key.public_key(),
            Self::Pretend(key) => *key,
        }
    }

    fn sign(&self, sign_hash: &[u8; 32]) -> [u8; 96] {
        match self {
            Self::Real(key) => key.sign(sign_hash),
            Self::Pretend(key) => pretend_signature(key, sign_hash),
        }
    }
}

/// Signatures that anybody can make and that cost next to nothing, for long simulations. A key
/// starts with its quorum's hash, and the rest of a quorum's own key is zero.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pretend;

fn pretend_signature(key: &[u8; 48], sign_hash: &[u8; 32]) -> [u8; 96] {
    let mut signature = [0; 96];
    signature[..32].copy_from_slice(&hash(&[key, sign_hash]));
    signature[32..64].copy_from_slice(sign_hash);
    signature[64..].copy_from_slice(&key[..32]);
    signature
}

fn pretend_quorum_key(quorum_hash: &[u8]) -> [u8; 48] {
    let mut key = [0; 48];
    key[..32].copy_from_slice(quorum_hash);
    key
}

impl SignatureScheme for Pretend {
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
        <&[u8; 48]>::try_from(public_key)
            .is_ok_and(|key| pretend_signature(key, sign_hash) == signature)
    }

    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError> {
        let failed = ConsensusError::Signature("threshold share");
        let (_, first) = shares.first().ok_or(failed.clone())?;
        if shares.iter().any(|(_, share)| share[32..] != first[32..]) {
            return Err(failed);
        }
        let mut sign_hash = [0; 32];
        sign_hash.copy_from_slice(&first[32..64]);
        Ok(pretend_signature(
            &pretend_quorum_key(&first[64..]),
            &sign_hash,
        ))
    }

    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError> {
        let (_, first) = shares.first().ok_or(ConsensusError::Signature("key"))?;
        Ok(pretend_quorum_key(&first[..32]))
    }
}

/// A quorum with the keys of all its members.
pub struct Quorum {
    /// The validator set.
    pub set: ValidatorSet,
    key: Key,
    shares: BTreeMap<[u8; 32], Key>,
}

/// The networks' validators: masternodes by number, and quorums by number.
pub struct World {
    seed: [u8; 32],
    /// The quorum type all quorums have.
    pub quorum_type: u8,
    size: usize,
    pretends: bool,
    edges: bool,
    quorums: BTreeMap<[u8; 32], Arc<Quorum>>,
}

impl Quorum {
    /// A member's secret and public key share, when the keys are real.
    pub fn share(&self, member: &[u8; 32]) -> Option<([u8; 32], [u8; 48])> {
        match self.shares.get(member)? {
            Key::Real(key) => Some((key.secret(), key.public_key())),
            Key::Pretend(_) => None,
        }
    }
}

impl World {
    /// A world whose quorums have this type and size.
    pub fn new(seed: u64, quorum_type: u8, size: usize) -> Self {
        Self {
            seed: hash(&[b"world", &seed.to_le_bytes()]),
            quorum_type,
            size,
            pretends: false,
            edges: false,
            quorums: BTreeMap::new(),
        }
    }

    /// The same world with keys for [`Pretend`].
    pub fn pretending(self) -> Self {
        Self {
            pretends: true,
            ..self
        }
    }

    /// The same world for runs at the edges, where the application's `params…` also ask for what
    /// is rare, or what no chain can take.
    pub fn at_edges(self) -> Self {
        Self {
            edges: true,
            ..self
        }
    }

    /// Whether the runs are at the edges.
    pub fn is_at_edges(&self) -> bool {
        self.edges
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
        let (key, shares) = if self.pretends {
            let share = |member: &[u8; 32]| {
                let mut key = pretend_quorum_key(&quorum_hash);
                // The only member has the quorum's own key.
                if members.len() > 1 {
                    key[32..].copy_from_slice(&member[..16]);
                }
                Key::Pretend(key)
            };
            let key = Key::Pretend(pretend_quorum_key(&quorum_hash));
            (key, members.iter().map(share).collect())
        } else {
            let (key, shares) = QuorumKey::split(&quorum_hash, threshold, &members)?;
            let shares: Vec<_> = shares.into_iter().map(Key::Real).collect();
            (Key::Real(key), shares)
        };
        let set = ValidatorSet {
            validators: members
                .iter()
                .zip(&shares)
                .map(|(member, share)| Validator {
                    pro_tx_hash: *member,
                    public_key: Some(share.public_key().to_vec()),
                    voting_power: VALIDATOR_POWER,
                    node_address: String::new(),
                    only_votes: false,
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

    /// All quorums that were made.
    pub fn quorums(&self) -> impl Iterator<Item = &Arc<Quorum>> {
        self.quorums.values()
    }

    /// The quorum with this hash, if it was made.
    pub fn quorum_with(&self, quorum_hash: &[u8; 32]) -> Option<&Arc<Quorum>> {
        self.quorums.get(quorum_hash)
    }

    /// The quorum of a validator set.
    pub fn quorum_of(&self, validators: &ValidatorSet) -> Option<&Arc<Quorum>> {
        self.quorums.get(&validators.quorum_hash)
    }
}

impl Quorum {
    /// A member's signature.
    pub fn sign(&self, member: &[u8; 32], item: &SignItem) -> Option<Vec<u8>> {
        let share = self.shares.get(member)?;
        Some(share.sign(&self.set.sign_hash(item)).to_vec())
    }

    /// The whole quorum's signature.
    pub fn sign_together(&self, item: &SignItem) -> Vec<u8> {
        self.key.sign(&self.set.sign_hash(item)).to_vec()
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
        let items = vote.extension_sign_items(chain_id).ok()?;
        let member = vote.pro_tx_hash;
        vote.signature = self.sign(&member, &vote.sign_item(chain_id))?;
        for (extension, item) in vote.extensions.iter_mut().zip(items) {
            extension.signature = self.sign(&member, &item)?;
        }
        Some(())
    }

    /// The quorum's commit of a block.
    pub fn commit(
        &self,
        chain_id: &str,
        (height, round): (i64, i32),
        block_id: &BlockId,
        extensions: Vec<pb::VoteExtension>,
    ) -> Option<Commit> {
        let mut commit = Commit {
            height,
            round,
            block_id: block_id.clone(),
            quorum_hash: self.set.quorum_hash.to_vec(),
            threshold_block_signature: Vec::new(),
            threshold_vote_extensions: extensions,
        };
        let items = commit.extension_sign_items(chain_id).ok()?;
        commit.threshold_block_signature = self.sign_together(&commit.sign_item(chain_id));
        for (extension, item) in commit.threshold_vote_extensions.iter_mut().zip(items) {
            extension.signature = self.sign_together(&item);
        }
        Some(commit)
    }
}

/// An application whose answers follow from the requests alone, so that every node's is the
/// same. Transactions tell it what to do:
///
/// - `reject…` and `unknown…` make it refuse a proposal, or say nothing about it;
/// - `quorum…` with a number hands the chain to another quorum, `bare…` to one whose members'
///   keys it leaves out;
/// - `params…` with a number changes the consensus parameters, and `threshold…` only the voting
///   power that decides;
/// - `seed…` asks for the seed of its block.
///
/// Those with a witness get along without theirs, but not with another one.
#[derive(Clone)]
pub struct App {
    /// Whether blocks have vote extensions.
    pub extends_votes: bool,
    /// Whether it refuses some commits although it accepted their votes.
    pub is_picky: bool,
}

/// A transaction with this content whose witness follows from it. With `large` in it, the witness
/// takes a few parts.
pub fn with_witness(content: &[u8]) -> Vec<u8> {
    let witness = made_up_witness(content);
    [&[0xff, 1], Sha256::digest(&witness).as_slice(), content].concat()
}

fn made_up_witness(content: &[u8]) -> Vec<u8> {
    let mut witness = [b"the witness of ", content].concat();
    if content.starts_with(b"large") {
        witness.resize(150_000, b'w');
    }
    witness
}

/// The witness of a transaction that [`with_witness`] made, or none.
pub fn witness_of(transaction: &[u8]) -> Vec<u8> {
    match is_envelope(transaction) {
        true => made_up_witness(transaction.get(34..).unwrap_or_default()),
        false => Vec::new(),
    }
}

/// A transaction with the witness that belongs to it.
pub fn offered(transaction: Vec<u8>) -> Witnessed {
    Witnessed {
        witness: witness_of(&transaction),
        transaction,
    }
}

/// The parts of the witnesses of a block with these transactions, when it needs any.
pub fn witness_parts(transactions: &[Vec<u8>]) -> Option<PartSet> {
    if !transactions.iter().any(|one| is_envelope(one)) {
        return None;
    }
    let witnesses = transactions.iter().map(|one| witness_of(one)).collect();
    let witnesses = pb::WitnessData { witnesses };
    Some(PartSet::from_bytes(&witnesses.encode_to_vec()))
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
    needs_seed: bool,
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
            needs_seed: transactions.iter().any(|one| one.starts_with(b"seed")),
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
                executed.params = Some(match world.edges {
                    true => edge_params_update(number),
                    false => params_update(number),
                });
            }
            if let Some(threshold) = number(transaction, b"threshold") {
                executed.params = Some(pb::ConsensusParams {
                    validator: Some(pb::ValidatorParams {
                        pub_key_types: vec!["bls12381".to_string()],
                        voting_power_threshold: Some(threshold),
                    }),
                    ..Default::default()
                });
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
        if request.height % 5 == 0 && request.max_witness_bytes > 1000 {
            let content = format!("added at {}", request.height);
            records.push((with_witness(content.as_bytes()), TxAction::Added));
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
                    witness: witness_of(&tx),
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
            seed_required: executed.needs_seed,
            ..Default::default()
        })
    }

    /// Answers `ProcessProposal`.
    pub fn process(
        &self,
        world: &mut World,
        request: &RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, ConsensusError> {
        let witnesses = request.txs.iter().map(|one| witness_of(one));
        if !request.witnesses.is_empty() && !witnesses.eq(request.witnesses.iter().cloned()) {
            return Err(ConsensusError::Application("other witnesses".to_string()));
        }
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
            seed_required: executed.needs_seed,
            ..Default::default()
        })
    }

    /// Whether a chain can take what a block changes.
    pub fn fits(&self, world: &mut World, chain: &ChainState, block: &Block) -> bool {
        self.answer(
            world,
            block.height(),
            &block.transactions,
            ProposalStatus::Accept,
        )
        .is_ok_and(|response| chain.outcome(&Bls, Changes::from(&response)).is_ok())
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
    ///
    /// Of some blocks it accepts the votes and still refuses the commits, in even rounds.
    pub fn verify(&self, request: &RequestVerifyVoteExtension) -> ResponseVerifyVoteExtension {
        let expected = self.extensions(&request.hash, request.height, request.round);
        let is_commit = request.validator_pro_tx_hash.is_empty();
        let is_picky = self.is_picky
            && is_commit
            && request.round % 2 == 0
            && request.hash[0].is_multiple_of(16);
        ResponseVerifyVoteExtension {
            status: if request.vote_extensions == expected && !is_picky {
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
        let outcome = match chain.outcome(bls, Changes::from(&response)) {
            Ok(outcome) => outcome,
            // A block whose changes no chain can take is still one that somebody can propose.
            Err(_) if world.edges => Outcome {
                app_hash: response.app_hash.clone(),
                results_hash: digest::results_hash(&response.tx_results),
                params: chain.params.clone(),
                validators: chain.validators.clone(),
                is_seed_due: false,
            },
            Err(error) => return Err(error),
        };
        let last_commit_hash = digest::commit_hash(&last_commit.threshold_block_signature);
        let witnesses = witness_parts(&transactions).filter(|_| chain.params.commits_to_all());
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
            witness_part_set_header: witnesses.map(|parts| parts.header().to_proto()),
            last_block_seed: None,
        };
        let parts = PartSet::from_bytes(&block.encode_to_vec());
        let block = Block::from_parts(&parts, &chain.params)?;
        Ok((Arc::new(block), Arc::new(parts)))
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
    let mut update = set.to_update();
    if !with_keys {
        for validator in &mut update.validator_updates {
            validator.pub_key = None;
        }
    }
    update
}

/// The parameters chains start with.
pub fn genesis_params(consensus_version: i32) -> ConsensusParams {
    let is_complete = consensus_version >= 3;
    let or_none = |value: i64| if is_complete { value } else { 0 };
    ConsensusParams {
        block_max_bytes: 2_097_152,
        block_max_gas: 57_631_392_000,
        evidence_max_age_blocks: 100_000,
        evidence_max_age: 172_800 * SECOND,
        evidence_max_bytes: 512_000,
        pub_key_types: vec!["bls12381".to_string()],
        max_witness_bytes: or_none(1 << 20),
        witness_retention: or_none(20),
        voting_power_threshold: is_complete.then_some(0),
        consensus_version,
        message_delay: 32 * SECOND,
        precision: 500 * MILLISECOND,
        propose: 30 * SECOND,
        propose_delta: SECOND,
        vote: 2 * SECOND,
        vote_delta: 500 * MILLISECOND,
        proposer_heartbeat: or_none(SECOND),
        proposer_silence: or_none(5 * SECOND),
        recheck_tx: true,
        ..Default::default()
    }
}

/// An update that does for a chain of any version: a complete one that brings the chain to
/// version 3, one that forbids witnesses, or one of the timeouts.
fn params_update(number: u64) -> pb::ConsensusParams {
    let is_complete = number.is_multiple_of(4);
    let mut params = genesis_params(if is_complete { 3 } else { 2 }).to_proto();
    if !is_complete {
        // An update need not name every group.
        params.version = None;
        params.evidence = None;
        params.synchrony = None;
        params.validator = None;
        params.block = params.block.filter(|_| number % 4 == 2);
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

/// How many updates [`edge_params_update`] tells apart.
pub const EDGE_UPDATES: usize = 20 * 720;

fn nanos(nanos: i64) -> Option<prost_types::Duration> {
    Some(prost_types::Duration {
        seconds: nanos / SECOND,
        nanos: (nanos % SECOND) as i32,
    })
}

fn version(consensus_version: i32) -> Option<pb::VersionParams> {
    Some(pb::VersionParams { consensus_version })
}

/// An update at or beyond the edge of what is valid. The number names one of twenty kinds, and
/// the rest of it a variant.
fn edge_params_update(number: u64) -> pb::ConsensusParams {
    let (kind, variant) = (number % 20, (number / 20) as usize);
    let pick = |values: &[i64]| values[variant % values.len()];
    let later = |count: usize, values: &[Option<prost_types::Duration>]| {
        values[(variant / count) % values.len()]
    };
    let mut params = pb::ConsensusParams::default();
    let complete = genesis_params(3).to_proto();
    let (ms, s) = (MILLISECOND, SECOND);
    match kind {
        // Nothing at all.
        0 => {}
        // Only the version: from one before the first to one after the last.
        1 => params.version = version((variant % 6) as i32 - 1),
        2 => params.version = version(1),
        // To version 2, with one of the proposer's timeouts, both or none.
        3 => {
            let (heartbeat, silence, propose) = [
                (None, None, None),
                (nanos(2 * s), None, None),
                (None, nanos(9 * s), None),
                (nanos(300 * ms), nanos(700 * ms), nanos(s)),
            ][variant % 4];
            params.version = version(2);
            params.timeout = Some(pb::TimeoutParams {
                proposer_heartbeat: heartbeat,
                proposer_silence: silence,
                propose,
                ..Default::default()
            })
            .filter(|timeout| *timeout != pb::TimeoutParams::default());
        }
        // To version 3 with every parameter, and other clocks, thresholds or sizes.
        4 => {
            params = complete;
            params.synchrony = Some(pb::SynchronyParams {
                message_delay: nanos(pick(&[1, ms, 300 * ms, 2 * s])),
                precision: later(4, &[nanos(1), nanos(ms), nanos(505 * ms)]),
            });
        }
        5 => {
            params = complete;
            params.validator = Some(pb::ValidatorParams {
                pub_key_types: vec!["bls12381".to_string()],
                voting_power_threshold: Some([100, 200, 300, 400, 700][variant % 5]),
            });
            params.block = params.block.take().map(|block| pb::BlockParams {
                max_bytes: [2_097_152, 300_000][(variant / 5) % 2],
                ..block
            });
        }
        // To version 3 with one thing left out or zero.
        6 => {
            params = complete;
            let timeout = params.timeout.unwrap_or_default();
            let block = params.block.unwrap_or_default();
            match variant % 12 {
                0 => params.abci = None,
                1 => params.synchrony = None,
                2 => params.evidence = None,
                3 => params.block = None,
                4 => params.validator = None,
                5 => {
                    params.synchrony = Some(pb::SynchronyParams {
                        message_delay: nanos(32 * s),
                        precision: None,
                    })
                }
                6 => {
                    params.timeout = Some(pb::TimeoutParams {
                        proposer_heartbeat: None,
                        ..timeout
                    })
                }
                7 => {
                    params.timeout = Some(pb::TimeoutParams {
                        proposer_silence: nanos(0),
                        ..timeout
                    })
                }
                8 => {
                    params.timeout = Some(pb::TimeoutParams {
                        vote_delta: None,
                        ..timeout
                    })
                }
                9 => {
                    params.block = Some(pb::BlockParams {
                        witness_retention: 0,
                        ..block
                    })
                }
                10 => {
                    params.block = Some(pb::BlockParams {
                        max_witness_bytes: 0,
                        ..block
                    })
                }
                _ => {
                    params.evidence = Some(pb::EvidenceParams {
                        max_age_duration: None,
                        ..params.evidence.unwrap_or_default()
                    })
                }
            }
        }
        7 => {
            params.synchrony = Some(pb::SynchronyParams {
                message_delay: nanos(pick(&[1, ms, 50 * ms, s, 0])),
                precision: later(5, &[None, nanos(1), nanos(ms), nanos(0)]),
            })
        }
        8 => {
            params.synchrony = Some(pb::SynchronyParams {
                message_delay: None,
                precision: nanos(pick(&[1, ms, 0, 2 * s, -1])),
            })
        }
        9 => {
            params.timeout = Some(pb::TimeoutParams {
                propose: nanos(pick(&[ms, 1, 0, 40 * s])),
                propose_delta: later(4, &[None, nanos(1), nanos(i64::MAX / 8), nanos(0)]),
                ..Default::default()
            })
        }
        10 => {
            params.timeout = Some(pb::TimeoutParams {
                vote: nanos(pick(&[ms, 1, 0, 40 * s])),
                vote_delta: later(4, &[None, nanos(1), nanos(i64::MAX / 8), nanos(0)]),
                ..Default::default()
            })
        }
        // One of the proposer's timeouts, which sets or keeps the other by the version.
        11 => {
            params.timeout = Some(pb::TimeoutParams {
                proposer_heartbeat: nanos(pick(&[0, 100 * ms, 2 * s, 10 * s, i64::MAX / 3])),
                ..Default::default()
            })
        }
        12 => {
            params.timeout = Some(pb::TimeoutParams {
                proposer_silence: nanos(pick(&[0, 100 * ms, 4, 5, 3 * s, 20 * s])),
                propose_delta: later(6, &[None, nanos(s), nanos(250 * ms)]),
                ..Default::default()
            })
        }
        13 => {
            let (heartbeat, silence) = [
                (s, s),
                (2 * s, 3 * s),
                (500 * ms, 600 * ms),
                (s, s + 1),
                (-1, s),
            ][variant % 5];
            params.timeout = Some(pb::TimeoutParams {
                proposer_heartbeat: nanos(heartbeat),
                proposer_silence: nanos(silence),
                ..Default::default()
            })
        }
        14 => {
            let (max_witness_bytes, witness_retention) =
                [(0, 0), (1 << 20, 20), (1 << 20, 0), (0, 5), (200_000, 1)][(variant / 6) % 5];
            params.block = Some(pb::BlockParams {
                max_bytes: pick(&[1000, 70_000, 2_097_152, 0, 104_857_600, 104_857_601]),
                max_gas: [-1, 57_631_392_000, -2, 10][(variant / 30) % 4],
                max_witness_bytes,
                witness_retention,
                ordered_from: 0,
            })
        }
        15 => {
            params.evidence = Some(pb::EvidenceParams {
                max_bytes: pick(&[0, 1000, 512_000, 2_097_153, -1]),
                max_age_num_blocks: [100_000, 1, 0][(variant / 5) % 3],
                max_age_duration: later(15, &[nanos(172_800 * s), nanos(1), nanos(0), None]),
            })
        }
        16 => {
            let thresholds = [0, 100, 200, 300, 700, 1100, u64::MAX];
            params.validator = Some(pb::ValidatorParams {
                pub_key_types: vec!["bls12381".to_string()],
                voting_power_threshold: thresholds.get(variant % 8).copied(),
            })
        }
        17 => {
            params.validator = Some(pb::ValidatorParams {
                pub_key_types: [vec![], vec!["rsa".to_string()], vec!["ed25519".to_string()]]
                    [variant % 3]
                    .clone(),
                voting_power_threshold: [None, Some(0)][(variant / 3) % 2],
            })
        }
        18 => {
            params.abci = Some(pb::AbciParams {
                recheck_tx: variant.is_multiple_of(2),
            })
        }
        // What the ordinary runs ask for.
        _ => params = params_update(variant as u64),
    }
    params
}
