//! Damages recorded blocks, commits and application responses, and compares the engine's verdict
//! on each with Tenderdash's.
//!
//! A quorum's signature hides every other check, so the cases use keys of their own: the
//! validator sets of the recorded state get new threshold keys, and a case is signed again after
//! it is damaged. The damage that must reach a signature check is done after signing.

use platform_consensus::proto::abci::{
    ResponseProcessProposal, ValidatorSetUpdate, ValidatorUpdate,
};
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::version::Consensus;
use platform_consensus::{digest, Bls, ChainState, Commit, QuorumKey, SignItem};
use prost::Message;
use prost_types::{Duration, Timestamp};

use crate::corpus::Record;
use crate::history::Difference;

/// A small generator, so that a seed names a case.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, end: usize) -> usize {
        (self.draw() % end.max(1) as u64) as usize
    }

    fn bytes(&mut self, length: usize) -> Vec<u8> {
        (0..length).map(|_| self.draw() as u8).collect()
    }
}

/// The block, the commit and the answer the application gives, with the state they meet.
#[derive(Clone)]
pub struct Case {
    pub state: ChainState,
    pub block: pb::Block,
    pub commit: pb::Commit,
    pub response: ResponseProcessProposal,
    keys: Keys,
}

/// A case as both implementations read it.
pub struct Encoded {
    pub state: ChainState,
    pub block: Vec<u8>,
    pub commit: Vec<u8>,
    pub response: Vec<u8>,
}

#[derive(Clone)]
struct Keys {
    current: QuorumKey,
    last: QuorumKey,
}

/// What a mutation does, and when.
pub enum Mutation {
    /// Changes content; the header's commitments and the signatures are then made to fit.
    Content(fn(&mut Case, &mut Random)),
    /// Changes the header; the block ID and the signatures are then made to fit.
    Header(fn(&mut Case, &mut Random)),
    /// Changes the commit before it is signed.
    Commit(fn(&mut Case, &mut Random)),
    /// Changes the signed messages.
    Signed(fn(&mut Case, &mut Random)),
    /// Changes the encoded block, which is then signed when it still decodes.
    BlockBytes(fn(&mut Vec<u8>, &mut Random)),
    /// Changes the encoded commit or response.
    OtherBytes(fn(&mut Encoded, &mut Random)),
}

impl Case {
    /// The recorded height under the test's keys.
    pub fn new(state: &ChainState, record: &Record) -> Result<Self, Difference> {
        let keys = Keys {
            current: QuorumKey::from_seed(&[1; 32])?,
            last: QuorumKey::from_seed(&[2; 32])?,
        };
        let mut state = state.clone();
        for (set, key) in [
            (&mut state.validators, &keys.current),
            (&mut state.last_validators, &keys.last),
        ] {
            set.threshold_public_key = key.public_key().to_vec();
            set.has_public_keys = false;
        }
        Ok(Self {
            state,
            block: pb::Block::decode(record.block.as_slice())?,
            commit: pb::Commit::decode(record.commit.as_slice())?,
            response: ResponseProcessProposal::decode(record.response.as_slice())?,
            keys,
        })
    }

    fn header(&mut self) -> &mut pb::Header {
        self.block.header.get_or_insert_default()
    }

    fn last_commit(&mut self) -> &mut pb::Commit {
        self.block.last_commit.get_or_insert_default()
    }

    /// Signs the previous commit and makes the header fit the block, the state and the answer.
    fn seal_content(&mut self) {
        let (chain_id, last_validators) = (
            self.state.chain_id.clone(),
            self.state.last_validators.clone(),
        );
        let last_key = self.keys.last.clone();
        if self
            .block
            .last_commit
            .as_ref()
            .is_some_and(|c| c.height > 0)
        {
            sign(
                self.last_commit(),
                &chain_id,
                last_validators.quorum_type,
                &last_key,
            );
        }
        let last_commit_hash = digest::commit_hash(&self.last_commit().threshold_block_signature);
        let data_hash = digest::data_hash(
            &self
                .block
                .data
                .as_ref()
                .map_or(vec![], |data| data.txs.clone()),
        );
        let evidence: Vec<Vec<u8>> = self
            .block
            .evidence
            .iter()
            .flat_map(|list| &list.evidence)
            .filter_map(|evidence| match &evidence.sum {
                Some(pb::evidence::Sum::DuplicateVoteEvidence(evidence)) => {
                    Some(evidence.encode_to_vec())
                }
                _ => None,
            })
            .collect();
        let state = self.state.clone();
        let params = match &self.response.consensus_param_updates {
            Some(update) => state.params.update(update).ok(),
            None => Some(state.params.clone()),
        };
        let validators = params.as_ref().and_then(|params| {
            let update = self.response.validator_set_update.as_ref();
            state.validators.update(&Bls, update, params).ok()
        });
        let results_hash = digest::results_hash(&self.response.tx_results);
        let app_hash = self.response.app_hash.clone();
        let header = self.header();
        header.last_commit_hash = last_commit_hash.to_vec();
        header.data_hash = data_hash.to_vec();
        header.evidence_hash = digest::evidence_hash(&evidence).to_vec();
        header.results_hash = results_hash.to_vec();
        header.app_hash = app_hash;
        header.validators_hash = state.validators.hash().to_vec();
        header.consensus_hash = state.params.hash().to_vec();
        if let Some(params) = params {
            header.next_consensus_hash = params.hash().to_vec();
        }
        if let Some(validators) = validators {
            header.next_validators_hash = validators.hash().to_vec();
        }
    }

    /// Makes the commit name the block.
    fn seal_block(&mut self) {
        let bytes = self.block.encode_to_vec();
        self.commit.block_id = Some(block_id(self.header(), &bytes));
    }

    fn sign_commit(&mut self) {
        let (chain_id, quorum_type) = (
            self.state.chain_id.clone(),
            self.state.validators.quorum_type,
        );
        let key = self.keys.current.clone();
        sign(&mut self.commit, &chain_id, quorum_type, &key);
    }

    fn encode(&self) -> Encoded {
        Encoded {
            state: self.state.clone(),
            block: self.block.encode_to_vec(),
            commit: self.commit.encode_to_vec(),
            response: self.response.encode_to_vec(),
        }
    }

    /// The case after a mutation, or as recorded when there is none.
    pub fn mutated(&self, mutation: Option<&Mutation>, random: &mut Random) -> Encoded {
        let mut case = self.clone();
        if let Some(Mutation::Content(change)) = mutation {
            change(&mut case, random);
        }
        case.seal_content();
        if let Some(Mutation::Header(change)) = mutation {
            change(&mut case, random);
        }
        case.seal_block();
        if let Some(Mutation::Commit(change)) = mutation {
            change(&mut case, random);
        }
        case.sign_commit();
        match mutation {
            Some(Mutation::Signed(change)) => change(&mut case, random),
            Some(Mutation::BlockBytes(change)) => {
                let mut encoded = case.encode();
                change(&mut encoded.block, random);
                if let Ok(block) = pb::Block::decode(encoded.block.as_slice()) {
                    let header = block.header.unwrap_or_default();
                    case.commit.block_id = Some(block_id(&header, &encoded.block));
                    case.sign_commit();
                    encoded.commit = case.commit.encode_to_vec();
                }
                return encoded;
            }
            Some(Mutation::OtherBytes(change)) => {
                let mut encoded = case.encode();
                change(&mut encoded, random);
                return encoded;
            }
            _ => {}
        }
        case.encode()
    }
}

fn block_id(header: &pb::Header, bytes: &[u8]) -> pb::BlockId {
    let parts = digest::block_part_set_header(bytes);
    pb::BlockId {
        hash: digest::header_hash(header).map_or(vec![], Vec::from),
        part_set_header: Some(pb::PartSetHeader {
            total: parts.total,
            hash: parts.hash,
        }),
        state_id: digest::state_id_hash(header).to_vec(),
    }
}

/// Signs a commit's block and vote extensions where they have a sign hash.
fn sign(commit: &mut pb::Commit, chain_id: &str, quorum_type: u8, key: &QuorumKey) {
    // Read with one extension at a time, as each may have no sign hash.
    let read = |extensions: &[pb::VoteExtension]| {
        Commit::from_proto(&pb::Commit {
            threshold_block_signature: vec![0; 96],
            threshold_vote_extensions: extensions.to_vec(),
            ..commit.clone()
        })
    };
    let Ok(unsigned) = read(&[]) else {
        return;
    };
    // A hash that is damaged has no sign hash either, and is refused before any signature.
    let quorum_hash = unsigned
        .quorum_hash
        .as_slice()
        .try_into()
        .unwrap_or([0; 32]);
    let sign = |item: SignItem| key.sign(&item.hash(quorum_type, &quorum_hash)).to_vec();
    let mut extensions = commit.threshold_vote_extensions.clone();
    for extension in &mut extensions {
        let items = read(std::slice::from_ref(extension))
            .and_then(|commit| commit.extension_sign_items(chain_id));
        if let Ok([item]) = items.as_deref() {
            extension.signature = sign(*item);
        }
    }
    commit.threshold_block_signature = sign(unsigned.sign_item(chain_id));
    commit.threshold_vote_extensions = extensions;
}

const INFINITY: u8 = 0xc0;

pub(crate) fn damage(bytes: &mut Vec<u8>, random: &mut Random) {
    match random.below(8) {
        _ if bytes.is_empty() => bytes.push(random.draw() as u8),
        3 => {
            // Where this ends a number, the number goes on with bits it has no room for.
            let index = random.below(bytes.len());
            let mut overlong = vec![bytes[index] | 0x80];
            overlong.resize(9 - random.below(2), 0x80);
            overlong.push(random.draw() as u8 & 0x7f);
            bytes.splice(index..=index, overlong);
        }
        4 => {
            // Whole fields come twice now and then.
            let start = random.below(bytes.len());
            let end = start + random.below(bytes.len() - start + 1);
            let again = bytes[start..end].to_vec();
            bytes.extend(again);
        }
        5 => {
            let copy = bytes.clone();
            bytes.extend(copy);
        }
        0 => bytes.truncate(random.below(bytes.len())),
        1 => bytes.push(random.draw() as u8),
        2 => bytes.clear(),
        _ => {
            let index = random.below(bytes.len());
            bytes[index] ^= 1 << random.below(8);
        }
    }
}

fn damage_encoding(bytes: &mut Vec<u8>, random: &mut Random) {
    let index = random.below(bytes.len());
    match random.below(6) {
        0 => bytes.truncate(index),
        1 => bytes.insert(index, random.draw() as u8),
        2 => {
            bytes.remove(index);
        }
        3 => bytes[index] = random.draw() as u8,
        4 => {
            let copied = bytes[index..(index + 1 + random.below(40)).min(bytes.len())].to_vec();
            bytes.splice(index..index, copied);
        }
        _ => bytes[index] ^= 1 << random.below(8),
    }
}

fn extension(kind: pb::VoteExtensionType, content: Vec<u8>) -> pb::VoteExtension {
    pb::VoteExtension {
        r#type: kind.into(),
        extension: content,
        ..Default::default()
    }
}

fn duplicate_vote(case: &Case, random: &mut Random) -> pb::DuplicateVoteEvidence {
    let vote = |hash: u8| pb::Vote {
        r#type: pb::SignedMsgType::Prevote.into(),
        height: case.state.last_height.max(1),
        block_id: Some(pb::BlockId {
            hash: vec![hash; 32],
            part_set_header: Some(pb::PartSetHeader {
                total: 1,
                hash: vec![hash; 32],
            }),
            state_id: vec![hash; 32],
        }),
        validator_pro_tx_hash: case.state.validators.validators[0].pro_tx_hash.to_vec(),
        block_signature: random_signature(),
        ..Default::default()
    };
    let _ = random;
    pb::DuplicateVoteEvidence {
        vote_a: Some(vote(1)),
        vote_b: Some(vote(2)),
        total_voting_power: case.state.validators.total_power(),
        validator_power: 100,
        timestamp: Some(case.state.last_block_time),
    }
}

fn random_signature() -> Vec<u8> {
    vec![7; 96]
}

fn put_evidence(case: &mut Case, evidence: pb::DuplicateVoteEvidence) {
    case.block.evidence = Some(pb::EvidenceList {
        evidence: vec![pb::Evidence {
            sum: Some(pb::evidence::Sum::DuplicateVoteEvidence(evidence)),
        }],
    });
}

fn chain_lock(height: u32) -> pb::CoreChainLock {
    pb::CoreChainLock {
        core_block_height: height,
        core_block_hash: vec![3; 32],
        signature: vec![4; 96],
    }
}

fn params(case: &mut Case) -> &mut pb::ConsensusParams {
    let current = case.state.params.to_proto();
    case.response.consensus_param_updates.insert(current)
}

fn rotation(case: &Case, members: usize) -> ValidatorSetUpdate {
    let key = |bytes: [u8; 48]| PublicKey {
        sum: Some(public_key::Sum::Bls12381(bytes.to_vec())),
    };
    ValidatorSetUpdate {
        validator_updates: (0..members)
            .map(|index| ValidatorUpdate {
                pub_key: None,
                power: 100,
                pro_tx_hash: vec![index as u8 ^ 0x5a; 32],
                node_address: String::new(),
            })
            .collect(),
        threshold_public_key: Some(key(case.keys.last.public_key())),
        quorum_hash: vec![9; 32],
    }
}

/// Every case, by a name that says what is wrong with it. The first is the recorded height.
pub fn cases() -> Vec<(&'static str, Option<Mutation>)> {
    std::iter::once(("as recorded", None))
        .chain(
            mutations()
                .into_iter()
                .map(|(name, mutation)| (name, Some(mutation))),
        )
        .collect()
}

fn mutations() -> Vec<(&'static str, Mutation)> {
    use pb::VoteExtensionType::{Default as Plain, ThresholdRecover, ThresholdRecoverRaw};
    use Mutation::{BlockBytes, Commit, Content, Header, OtherBytes, Signed};
    vec![
        // Fields of the header that the state or the application's answer fixes.
        (
            "header version block",
            Header(|c, r| {
                c.header().version = Some(Consensus {
                    block: [0, 13, 15, u64::MAX][r.below(4)],
                    app: 1,
                });
            }),
        ),
        (
            "header version app",
            Header(|c, r| {
                c.header().version = Some(Consensus {
                    block: 14,
                    app: r.draw(),
                });
            }),
        ),
        (
            "header no version",
            Header(|c, _| c.header().version = None),
        ),
        (
            "header chain ID",
            Header(|c, r| {
                c.header().chain_id = ["", "other", &"x".repeat(51)][r.below(3)].to_string();
            }),
        ),
        (
            "header height",
            Header(|c, r| {
                let height = c.header().height;
                c.header().height = [0, -1, height - 1, height + 1, i64::MAX][r.below(5)];
            }),
        ),
        (
            "header core height",
            Header(|c, r| {
                let height = c.header().core_chain_locked_height;
                c.header().core_chain_locked_height = [0, height - 1, height + 1][r.below(3)];
            }),
        ),
        (
            "header time before the last block",
            Header(|c, r| {
                let last = c.state.last_block_time;
                c.header().time = Some(match r.below(3) {
                    0 => last,
                    1 => Timestamp {
                        seconds: last.seconds - 1,
                        nanos: last.nanos,
                    },
                    _ => Timestamp {
                        seconds: 0,
                        nanos: 0,
                    },
                });
            }),
        ),
        (
            "header time after the last block",
            Header(|c, r| {
                let last = c.state.last_block_time;
                c.header().time = Some(Timestamp {
                    seconds: last.seconds + 1,
                    nanos: r.below(1_000_000_000) as i32,
                });
            }),
        ),
        (
            "header time out of range",
            Header(|c, r| {
                c.header().time = Some(
                    [
                        Timestamp {
                            seconds: 1,
                            nanos: 1_000_000_000,
                        },
                        Timestamp {
                            seconds: 1,
                            nanos: -1,
                        },
                        Timestamp {
                            seconds: 253_402_300_800,
                            nanos: 0,
                        },
                        Timestamp {
                            seconds: 253_402_300_799,
                            nanos: 999_999_999,
                        },
                        Timestamp {
                            seconds: -62_135_596_801,
                            nanos: 0,
                        },
                        Timestamp {
                            seconds: i64::MAX,
                            nanos: 0,
                        },
                    ][r.below(6)],
                );
            }),
        ),
        ("header no time", Header(|c, _| c.header().time = None)),
        (
            "header no last block ID",
            Header(|c, _| c.header().last_block_id = None),
        ),
        (
            "header last block hash",
            Header(|c, r| {
                damage(
                    &mut c.header().last_block_id.get_or_insert_default().hash,
                    r,
                )
            }),
        ),
        (
            "header last state ID",
            Header(|c, r| {
                damage(
                    &mut c.header().last_block_id.get_or_insert_default().state_id,
                    r,
                )
            }),
        ),
        (
            "header last parts",
            Header(|c, r| {
                let parts = c
                    .header()
                    .last_block_id
                    .get_or_insert_default()
                    .part_set_header
                    .get_or_insert_default();
                if r.below(2) == 0 {
                    damage(&mut parts.hash, r)
                } else {
                    parts.total = [0, 2, 1601, 1602, u32::MAX][r.below(5)]
                }
            }),
        ),
        (
            "header last commit hash",
            Header(|c, r| damage(&mut c.header().last_commit_hash, r)),
        ),
        (
            "header data hash",
            Header(|c, r| damage(&mut c.header().data_hash, r)),
        ),
        (
            "header validators hash",
            Header(|c, r| damage(&mut c.header().validators_hash, r)),
        ),
        (
            "header next validators hash",
            Header(|c, r| damage(&mut c.header().next_validators_hash, r)),
        ),
        (
            "header consensus hash",
            Header(|c, r| damage(&mut c.header().consensus_hash, r)),
        ),
        (
            "header next consensus hash",
            Header(|c, r| damage(&mut c.header().next_consensus_hash, r)),
        ),
        (
            "header app hash",
            Header(|c, r| damage(&mut c.header().app_hash, r)),
        ),
        (
            "header results hash",
            Header(|c, r| damage(&mut c.header().results_hash, r)),
        ),
        (
            "header evidence hash",
            Header(|c, r| damage(&mut c.header().evidence_hash, r)),
        ),
        (
            "header proposer bytes",
            Header(|c, r| damage(&mut c.header().proposer_pro_tx_hash, r)),
        ),
        (
            "header proposer another member",
            Header(|c, r| {
                let index = r.below(c.state.validators.validators.len());
                c.header().proposer_pro_tx_hash =
                    c.state.validators.validators[index].pro_tx_hash.to_vec();
            }),
        ),
        (
            "header proposed app version",
            Header(|c, r| c.header().proposed_app_version = r.draw()),
        ),
        ("no header", Content(|c, _| c.block.header = None)),
        // The block's other content.
        (
            "another transaction",
            Content(|c, r| {
                c.block.data.get_or_insert_default().txs.push(r.bytes(40));
                c.response.tx_results.push(Default::default());
            }),
        ),
        (
            "a transaction without a result",
            Content(|c, r| c.block.data.get_or_insert_default().txs.push(r.bytes(4))),
        ),
        (
            "many parts",
            Content(|c, r| {
                let size = 60_000 + r.below(80_000);
                c.block.data.get_or_insert_default().txs.push(r.bytes(size));
                c.response.tx_results.push(Default::default());
            }),
        ),
        ("no data", Header(|c, _| c.block.data = None)),
        (
            "the data changed after the hash",
            Header(|c, r| c.block.data.get_or_insert_default().txs.push(r.bytes(3))),
        ),
        (
            "a new chain lock",
            Content(|c, r| {
                let last = c.state.last_core_chain_locked_height;
                let height = [last, last - 1, last + 1, last + 100][r.below(4)];
                c.block.core_chain_lock = Some(chain_lock(height));
                c.header().core_chain_locked_height = height;
            }),
        ),
        (
            "a chain lock of another height",
            Content(|c, _| {
                let last = c.state.last_core_chain_locked_height;
                c.block.core_chain_lock = Some(chain_lock(last + 2));
                c.header().core_chain_locked_height = last + 1;
            }),
        ),
        (
            "a malformed chain lock",
            Content(|c, r| {
                let height = c.state.last_core_chain_locked_height + 1;
                let mut lock = chain_lock(height);
                match r.below(4) {
                    0 => damage(&mut lock.core_block_hash, r),
                    1 => damage(&mut lock.signature, r),
                    2 => lock.core_block_height = 0,
                    _ => lock.core_block_hash.clear(),
                }
                c.header().core_chain_locked_height = lock.core_block_height;
                c.block.core_chain_lock = Some(lock);
            }),
        ),
        (
            "evidence",
            Content(|c, r| {
                let e = duplicate_vote(c, r);
                put_evidence(c, e)
            }),
        ),
        (
            "malformed evidence",
            Content(|c, r| {
                let mut e = duplicate_vote(c, r);
                let vote = e.vote_a.get_or_insert_default();
                match r.below(13) {
                    0 => std::mem::swap(&mut e.vote_a, &mut e.vote_b),
                    1 => e.vote_b = None,
                    2 => vote.r#type = 32,
                    3 => vote.height = -1,
                    4 => vote.round = -1,
                    5 => vote.validator_index = -1,
                    6 => vote.block_signature.clear(),
                    7 => vote.block_signature.push(1),
                    8 => vote.validator_pro_tx_hash.truncate(20),
                    9 => vote
                        .vote_extensions
                        .push(extension(ThresholdRecoverRaw, vec![1; 32])),
                    10 => vote.block_id = None,
                    11 => e.timestamp = None,
                    _ => {
                        e.timestamp = Some(Timestamp {
                            seconds: 1,
                            nanos: -5,
                        })
                    }
                }
                put_evidence(c, e);
            }),
        ),
        (
            "evidence of a precommit with extensions",
            Content(|c, r| {
                let mut e = duplicate_vote(c, r);
                for vote in [&mut e.vote_a, &mut e.vote_b].into_iter().flatten() {
                    vote.r#type = pb::SignedMsgType::Precommit.into();
                    let mut ext = extension(ThresholdRecoverRaw, vec![1; 32]);
                    ext.signature = random_signature();
                    match r.below(6) {
                        0 => ext.sign_request_id = Some(b"\x06plwdtx1".to_vec()),
                        1 => ext.sign_request_id = Some(b"dpevote2".to_vec()),
                        2 => ext.sign_request_id = Some(b"other".to_vec()),
                        3 => ext.signature.clear(),
                        4 => ext.extension.pop().map_or((), drop),
                        _ => {}
                    }
                    vote.vote_extensions.push(ext);
                }
                put_evidence(c, e);
            }),
        ),
        (
            "evidence over the limit",
            Content(|c, r| {
                let e = duplicate_vote(c, r);
                put_evidence(c, e);
                c.state.params.evidence_max_bytes = 100;
            }),
        ),
        (
            "evidence of no type",
            Content(|c, _| {
                c.block.evidence = Some(pb::EvidenceList {
                    evidence: vec![pb::Evidence { sum: None }],
                });
            }),
        ),
        // The previous commit, signed again unless the change comes later.
        ("no last commit", Header(|c, _| c.block.last_commit = None)),
        (
            "last commit height",
            Content(|c, r| {
                let h = c.last_commit().height;
                c.last_commit().height = [h + 1, h - 1, 0, -1][r.below(4)]
            }),
        ),
        (
            "last commit round",
            Content(|c, r| c.last_commit().round = [1, 7, -1][r.below(3)]),
        ),
        (
            "last commit block",
            Content(|c, r| {
                damage(
                    &mut c.last_commit().block_id.get_or_insert_default().hash,
                    r,
                )
            }),
        ),
        (
            "last commit state",
            Content(|c, r| {
                damage(
                    &mut c.last_commit().block_id.get_or_insert_default().state_id,
                    r,
                )
            }),
        ),
        (
            "last commit quorum",
            Content(|c, r| damage(&mut c.last_commit().quorum_hash, r)),
        ),
        (
            "last commit signature",
            Header(|c, r| {
                damage(&mut c.last_commit().threshold_block_signature, r);
                let hash = digest::commit_hash(&c.last_commit().threshold_block_signature);
                c.header().last_commit_hash = hash.to_vec();
            }),
        ),
        (
            "last commit extension",
            Content(|c, r| {
                let ext = extension(ThresholdRecoverRaw, r.bytes(32));
                c.last_commit().threshold_vote_extensions.push(ext);
            }),
        ),
        (
            "last commit extension unsigned",
            Header(|c, r| {
                let ext = extension(ThresholdRecoverRaw, r.bytes(32));
                c.last_commit().threshold_vote_extensions.push(ext);
            }),
        ),
        // The commit.
        (
            "commit height",
            Commit(|c, r| {
                let h = c.commit.height;
                c.commit.height = [h + 1, h - 1, 0, -1][r.below(4)]
            }),
        ),
        (
            "commit round",
            Commit(|c, r| c.commit.round = [1, 100, i32::MAX, -1][r.below(4)]),
        ),
        (
            "commit round after signing",
            Signed(|c, _| c.commit.round += 1),
        ),
        (
            "commit block hash",
            Commit(|c, r| damage(&mut c.commit.block_id.get_or_insert_default().hash, r)),
        ),
        (
            "commit state ID",
            Commit(|c, r| damage(&mut c.commit.block_id.get_or_insert_default().state_id, r)),
        ),
        (
            "commit parts",
            Commit(|c, r| {
                let parts = c
                    .commit
                    .block_id
                    .get_or_insert_default()
                    .part_set_header
                    .get_or_insert_default();
                if r.below(2) == 0 {
                    damage(&mut parts.hash, r)
                } else {
                    parts.total += 1
                }
            }),
        ),
        (
            "commit no block ID",
            Commit(|c, _| c.commit.block_id = None),
        ),
        (
            "commit quorum",
            Commit(|c, r| damage(&mut c.commit.quorum_hash, r)),
        ),
        (
            "commit signature",
            Signed(|c, r| damage(&mut c.commit.threshold_block_signature, r)),
        ),
        (
            "commit signature of infinity",
            Signed(|c, _| {
                c.commit.threshold_block_signature = vec![0; 96];
                c.commit.threshold_block_signature[0] = INFINITY;
            }),
        ),
        (
            "commit signature of zeros",
            Signed(|c, _| c.commit.threshold_block_signature = vec![0; 96]),
        ),
        (
            "commit signature of another quorum",
            Signed(|c, _| {
                let (chain_id, quorum_type) =
                    (c.state.chain_id.clone(), c.state.validators.quorum_type);
                let key = c.keys.last.clone();
                sign(&mut c.commit, &chain_id, quorum_type, &key);
            }),
        ),
        (
            "commit signature negated",
            Signed(|c, _| c.commit.threshold_block_signature[0] ^= 0x20),
        ),
        (
            "commit extension",
            Commit(|c, r| {
                let kind = [ThresholdRecover, ThresholdRecoverRaw][r.below(2)];
                let count = 1 + r.below(4);
                for _ in 0..count {
                    let mut ext = extension(kind, r.bytes(32));
                    if kind == ThresholdRecoverRaw && r.below(2) == 0 {
                        ext.sign_request_id = Some(r.bytes(10));
                    }
                    c.commit.threshold_vote_extensions.push(ext);
                }
            }),
        ),
        (
            "commit extension with an empty request ID",
            Commit(|c, r| {
                let mut ext = extension(ThresholdRecoverRaw, r.bytes(32));
                ext.sign_request_id = Some(vec![]);
                c.commit.threshold_vote_extensions.push(ext);
            }),
        ),
        (
            "commit extension with a request ID it cannot have",
            Commit(|c, r| {
                let mut ext = extension(ThresholdRecover, r.bytes(10));
                ext.sign_request_id = Some(r.bytes(10));
                c.commit.threshold_vote_extensions.push(ext);
            }),
        ),
        (
            "commit raw extension of another size",
            Commit(|c, r| {
                let size = [0, 31, 33][r.below(3)];
                c.commit
                    .threshold_vote_extensions
                    .push(extension(ThresholdRecoverRaw, r.bytes(size)));
            }),
        ),
        (
            "commit empty extension",
            Commit(|c, _| {
                c.commit
                    .threshold_vote_extensions
                    .push(extension(ThresholdRecover, vec![]))
            }),
        ),
        (
            "commit default extension",
            Commit(|c, r| {
                c.commit
                    .threshold_vote_extensions
                    .push(extension(Plain, r.bytes(5)))
            }),
        ),
        (
            "commit extension of an unknown type",
            Commit(|c, r| {
                let mut ext = extension(Plain, r.bytes(5));
                ext.r#type = [3, 100, -1][r.below(3)];
                c.commit.threshold_vote_extensions.push(ext);
            }),
        ),
        (
            "commit extensions at the limit",
            Commit(|c, r| {
                c.commit.threshold_vote_extensions = (0..32)
                    .map(|_| extension(ThresholdRecoverRaw, r.bytes(32)))
                    .collect();
            }),
        ),
        (
            "commit extensions over the limit",
            Commit(|c, r| {
                c.commit.threshold_vote_extensions = (0..33)
                    .map(|_| extension(ThresholdRecoverRaw, r.bytes(32)))
                    .collect();
            }),
        ),
        (
            "commit extension signature",
            Signed(|c, r| {
                let mut ext = extension(ThresholdRecoverRaw, r.bytes(32));
                ext.signature = random_signature();
                c.commit.threshold_vote_extensions.push(ext);
            }),
        ),
        (
            "commit extensions in another order",
            Commit(|c, r| {
                c.commit.threshold_vote_extensions = (0..3)
                    .map(|_| extension(ThresholdRecoverRaw, r.bytes(32)))
                    .collect();
                c.commit.threshold_vote_extensions.reverse();
            }),
        ),
        // The application's answer.
        (
            "answer app hash",
            Signed(|c, r| damage(&mut c.response.app_hash, r)),
        ),
        (
            "answer app hash of another size",
            Content(|c, r| {
                let size = [0, 20, 33][r.below(3)];
                c.response.app_hash = r.bytes(size)
            }),
        ),
        (
            "answer status",
            Signed(|c, r| c.response.status = [0, 2, 9][r.below(3)]),
        ),
        (
            "answer result code",
            Signed(|c, _| match c.response.tx_results.first_mut() {
                Some(result) => result.code ^= 1,
                None => c.response.app_hash[0] ^= 1,
            }),
        ),
        (
            "answer result log",
            Signed(|c, _| {
                for result in &mut c.response.tx_results {
                    result.log = "differs".to_string();
                }
            }),
        ),
        (
            "answer extra result",
            Signed(|c, _| c.response.tx_results.push(Default::default())),
        ),
        (
            "params update",
            Content(|c, r| {
                let app_version = r.draw();
                let update = params(c);
                update.version.get_or_insert_default().app_version = app_version;
                update.block.get_or_insert_default().max_gas = 77;
            }),
        ),
        (
            "params update after the hash",
            Signed(|c, _| params(c).block.get_or_insert_default().max_gas = 78),
        ),
        (
            "params empty update",
            Content(|c, _| c.response.consensus_param_updates = Some(Default::default())),
        ),
        (
            "params liveness",
            Content(|c, r| {
                let choice = r.below(5);
                let update = params(c);
                update.version.get_or_insert_default().consensus_version = 2;
                let timeout = update.timeout.get_or_insert_default();
                let seconds = |seconds| Some(Duration { seconds, nanos: 0 });
                match choice {
                    0 => timeout.proposer_heartbeat = seconds(2),
                    1 => timeout.proposer_silence = seconds(3),
                    2 => {
                        timeout.proposer_heartbeat = seconds(9);
                        timeout.proposer_silence = seconds(4)
                    }
                    3 => timeout.proposer_heartbeat = seconds(-1),
                    _ => {}
                }
            }),
        ),
        (
            "params invalid",
            Content(|c, r| {
                let choice = r.below(9);
                let update = params(c);
                let zero = Some(Duration {
                    seconds: 0,
                    nanos: 0,
                });
                match choice {
                    0 => update.block.get_or_insert_default().max_bytes = 0,
                    1 => update.block.get_or_insert_default().max_bytes = 104_857_601,
                    2 => update.block.get_or_insert_default().max_gas = -2,
                    3 => update.evidence.get_or_insert_default().max_bytes = i64::MAX,
                    4 => update.evidence.get_or_insert_default().max_age_num_blocks = 0,
                    5 => update
                        .validator
                        .get_or_insert_default()
                        .pub_key_types
                        .clear(),
                    6 => {
                        update.validator.get_or_insert_default().pub_key_types =
                            vec!["sr25519".to_string()]
                    }
                    7 => update.synchrony.get_or_insert_default().precision = zero,
                    _ => update.timeout.get_or_insert_default().vote = zero,
                }
            }),
        ),
        (
            "params threshold",
            Content(|c, r| {
                let total = c.state.validators.total_power() as u64;
                let threshold = [100, total, total + 1, 0, u64::MAX][r.below(5)];
                params(c)
                    .validator
                    .get_or_insert_default()
                    .voting_power_threshold = Some(threshold);
            }),
        ),
        (
            "rotation",
            Content(|c, r| {
                let members = [67, 100, 80][r.below(3)];
                c.response.validator_set_update = Some(rotation(c, members));
            }),
        ),
        (
            "rotation to a set of another size",
            Content(|c, r| {
                let members = [0, 1, 66, 101][r.below(4)];
                c.response.validator_set_update = Some(rotation(c, members));
            }),
        ),
        (
            "rotation malformed",
            Content(|c, r| {
                let mut update = rotation(c, 100);
                match r.below(8) {
                    0 => update.threshold_public_key = None,
                    1 => update.quorum_hash.truncate(31),
                    2 => {
                        update.validator_updates[1].pro_tx_hash =
                            update.validator_updates[0].pro_tx_hash.clone()
                    }
                    3 => update.validator_updates[3].power = 0,
                    4 => update.validator_updates[3].power = 1,
                    5 => update.validator_updates[3].power = -100,
                    6 => update.validator_updates[3].pro_tx_hash.clear(),
                    _ => {
                        update.threshold_public_key = Some(PublicKey {
                            sum: Some(public_key::Sum::Bls12381(vec![1; 47])),
                        })
                    }
                }
                c.response.validator_set_update = Some(update);
            }),
        ),
        (
            "rotation with a node address",
            Content(|c, r| {
                const PIECES: [&str; 16] = [
                    "tcp://",
                    "http://",
                    "41b308f737ca9e39f67b553158903198a88c516e",
                    "@",
                    "52.43.13.9",
                    ":36656",
                    ":",
                    "/a",
                    "[::1]",
                    "node.example",
                    "%41",
                    "%",
                    "?q",
                    "#f",
                    "::1",
                    "-",
                ];
                let mut update = rotation(c, 100);
                let count = 1 + r.below(6);
                update.validator_updates[0].node_address = match r.below(3) {
                    0 => (0..count).map(|_| PIECES[r.below(PIECES.len())]).collect(),
                    _ => {
                        let mut address =
                            b"tcp://41b308f737ca9e39f67b553158903198a88c516e@52.43.13.9:36656"
                                .to_vec();
                        let index = r.below(address.len());
                        address[index] = 32 + r.below(95) as u8;
                        String::from_utf8_lossy(&address).into_owned()
                    }
                };
                c.response.validator_set_update = Some(update);
            }),
        ),
        (
            "rotation after the hash",
            Signed(|c, _| c.response.validator_set_update = Some(rotation(c, 100))),
        ),
        (
            "members change in the same quorum",
            Content(|c, r| {
                let mut update = rotation(c, 1 + r.below(3));
                update.quorum_hash = c.state.validators.quorum_hash.to_vec();
                let member = c.state.validators.validators[r.below(3)]
                    .pro_tx_hash
                    .to_vec();
                update.validator_updates.push(ValidatorUpdate {
                    pub_key: None,
                    power: [0, 100][r.below(2)],
                    pro_tx_hash: member,
                    node_address: String::new(),
                });
                c.response.validator_set_update = Some(update);
            }),
        ),
        // Encodings.
        ("block bytes", BlockBytes(damage_encoding)),
        (
            "block header bytes",
            BlockBytes(|bytes, r| {
                let mut head = bytes[..400.min(bytes.len())].to_vec();
                let tail = bytes[head.len()..].to_vec();
                damage_encoding(&mut head, r);
                head.extend(tail);
                *bytes = head;
            }),
        ),
        (
            "block with an unknown field",
            BlockBytes(|bytes, _| bytes.extend([0xa2, 0x06, 1, 5])),
        ),
        (
            "block with its header twice",
            BlockBytes(|bytes, _| {
                let copy = pb::Block::decode(bytes.as_slice()).unwrap_or_default();
                bytes.extend(
                    pb::Block {
                        header: copy.header,
                        ..Default::default()
                    }
                    .encode_to_vec(),
                );
            }),
        ),
        (
            "commit bytes",
            OtherBytes(|e, r| damage_encoding(&mut e.commit, r)),
        ),
        (
            "answer bytes",
            OtherBytes(|e, r| damage_encoding(&mut e.response, r)),
        ),
    ]
}
