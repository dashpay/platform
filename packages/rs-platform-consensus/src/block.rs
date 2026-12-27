use crate::proto::types as pb;
use prost::Message;
use prost_types::Timestamp;

use crate::crypto::sha256;
use crate::digest;
use crate::evidence::{decode_evidence, evidence_list, GO_ZERO_TIME};
use crate::sign::{
    block_id_hash, extension_sign_items, is_order_chain, vote_extension_type, vote_sign_item,
    SignItem, ORDER_CHAIN_SUFFIX,
};
use crate::wire::{decode_without, raw_fields};
use crate::{decode, BlockSeed, ConsensusError, ConsensusParams, PartSet, Time, VoteType};

/// The bytes in each part of a block but the last.
pub const BLOCK_PART_SIZE: usize = 65_536;
const MAX_BLOCK_PARTS: u32 = 1_601;
const MAX_CHAIN_ID_LEN: usize = 50;
/// Tenderdash's `BlockProtocol`, the version of the block's data structures.
pub(crate) const BLOCK_PROTOCOL: u64 = 14;
/// The field of a block that commits to its witnesses, which older consensus versions pass over.
const WITNESS_FIELD: i32 = 6;
/// The field of a block that holds the seed of the one before it, from consensus version 4 on.
const SEED_FIELD: i32 = 7;

/// How a block's bytes were cut into parts, and the Merkle root of the parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartSetHeader {
    /// The number of parts.
    pub total: u32,
    /// The Merkle root of the parts, or empty.
    pub hash: Vec<u8>,
}

/// What a commit commits to: a block's header, its bytes and the state it leads to.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockId {
    /// The header's hash, or empty.
    pub hash: Vec<u8>,
    /// The block's parts.
    pub part_set_header: PartSetHeader,
    /// The hash of the state ID.
    pub state_id: Vec<u8>,
}

impl BlockId {
    /// The hash of the ID that votes for the block hold, and that its seed signs.
    pub fn signed_hash(&self) -> [u8; 32] {
        block_id_hash(self)
    }

    /// Reads an ID, checking the sizes of its hashes.
    pub fn from_proto(block_id: Option<&pb::BlockId>) -> Result<Self, ConsensusError> {
        let block_id = block_id.cloned().unwrap_or_default();
        let parts = block_id.part_set_header.unwrap_or_default();
        check_hash("block ID", &block_id.hash)?;
        check_hash("block ID", &parts.hash)?;
        if parts.total > MAX_BLOCK_PARTS {
            return Err(ConsensusError::malformed("block ID", "too many parts"));
        }
        if !block_id.hash.is_empty() && block_id.state_id.len() != 32 {
            return Err(ConsensusError::malformed(
                "block ID",
                "the state ID is not 32 bytes",
            ));
        }
        Ok(Self {
            hash: block_id.hash,
            part_set_header: PartSetHeader {
                total: parts.total,
                hash: parts.hash,
            },
            state_id: block_id.state_id,
        })
    }

    /// The ID as messages hold it.
    pub fn to_proto(&self) -> pb::BlockId {
        pb::BlockId {
            hash: self.hash.clone(),
            part_set_header: Some(self.part_set_header.to_proto()),
            state_id: self.state_id.clone(),
        }
    }

    /// Whether this names no block, as in a vote for nil.
    pub fn is_nil(&self) -> bool {
        self.hash.is_empty()
            && self.part_set_header.total == 0
            && self.part_set_header.hash.is_empty()
            && self.state_id.is_empty()
    }

    /// Whether every part of the ID is present.
    pub fn is_complete(&self) -> bool {
        self.hash.len() == 32
            && self.part_set_header.total > 0
            && self.part_set_header.hash.len() == 32
            && self.state_id.len() == 32
    }

    /// The bytes that order the votes of a duplicate vote.
    pub(crate) fn key(&self) -> Vec<u8> {
        let mut key = self.hash.clone();
        key.extend(self.part_set_header.to_proto().encode_to_vec());
        key.extend(&self.state_id);
        key
    }
}

impl PartSetHeader {
    /// The header as messages hold it.
    pub fn to_proto(&self) -> pb::PartSetHeader {
        pb::PartSetHeader {
            total: self.total,
            hash: self.hash.clone(),
        }
    }

    /// Reads a header without checking it.
    pub fn from_proto(header: &pb::PartSetHeader) -> Self {
        Self {
            total: header.total,
            hash: header.hash.clone(),
        }
    }
}

/// A quorum's decision on a block: one threshold signature, and one for each vote extension.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    /// The height of the block.
    pub height: i64,
    /// The round the block was decided in.
    pub round: i32,
    /// The block.
    pub block_id: BlockId,
    /// The quorum that signed, as Dash Core prints its hash. Only the hash of the validators at
    /// the commit's height will do, and the commit of a chain's first block has none.
    pub quorum_hash: Vec<u8>,
    /// The quorum's signature over the block.
    pub threshold_block_signature: Vec<u8>,
    /// The vote extensions the quorum signed.
    pub threshold_vote_extensions: Vec<pb::VoteExtension>,
}

impl Commit {
    /// Decodes a commit and checks what needs no chain state.
    pub fn decode(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let commit = decode::<pb::Commit>(bytes)?;
        Self::from_proto(&commit)
    }

    /// The commit the first block of a chain holds.
    pub fn empty() -> Self {
        Self {
            height: 0,
            round: 0,
            block_id: BlockId::default(),
            quorum_hash: Vec::new(),
            threshold_block_signature: Vec::new(),
            threshold_vote_extensions: Vec::new(),
        }
    }

    /// What the quorum signs for the block.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        vote_sign_item(
            chain_id,
            VoteType::Precommit,
            self.height,
            self.round,
            &self.block_id,
        )
    }

    /// What the quorum signs for the vote extensions.
    pub fn extension_sign_items(&self, chain_id: &str) -> Result<Vec<SignItem>, ConsensusError> {
        extension_sign_items(
            chain_id,
            self.height,
            self.round,
            &self.threshold_vote_extensions,
        )
    }

    /// The commit as messages hold it.
    pub fn to_proto(&self) -> pb::Commit {
        pb::Commit {
            height: self.height,
            round: self.round,
            block_id: Some(self.block_id.to_proto()),
            quorum_hash: self.quorum_hash.clone(),
            threshold_block_signature: self.threshold_block_signature.clone(),
            threshold_vote_extensions: self.threshold_vote_extensions.clone(),
        }
    }

    /// Checks what needs no chain state in a decoded commit.
    pub fn from_proto(commit: &pb::Commit) -> Result<Self, ConsensusError> {
        let malformed = |reason: &str| Err(ConsensusError::malformed("commit", reason));
        let block_id = BlockId::from_proto(commit.block_id.as_ref())?;
        if commit.height < 0 || commit.round < 0 {
            return malformed("a negative height or round");
        }
        if commit.height >= 1 {
            if block_id.is_nil() {
                return malformed("no block is committed");
            }
            if commit.threshold_block_signature.len() != 96 {
                return malformed("the block signature is not 96 bytes");
            }
        }
        for extension in &commit.threshold_vote_extensions {
            vote_extension_type(extension)?;
        }
        Ok(Self {
            height: commit.height,
            round: commit.round,
            block_id,
            quorum_hash: commit.quorum_hash.clone(),
            threshold_block_signature: commit.threshold_block_signature.clone(),
            threshold_vote_extensions: commit.threshold_vote_extensions.clone(),
        })
    }
}

/// A decoded block whose header matches its content, with its ID.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The header as it was encoded.
    pub header: pb::Header,
    /// The transactions.
    pub transactions: Vec<Vec<u8>>,
    /// The new core chain lock, when the block has one.
    pub core_chain_lock: Option<pb::CoreChainLock>,
    /// The commit of the previous block.
    pub last_commit: Commit,
    /// The evidence against validators that voted twice.
    pub evidence: Vec<pb::DuplicateVoteEvidence>,
    /// The encoded size of the evidence, which the consensus parameters limit.
    pub evidence_size: i64,
    /// The parts of the witnesses of its transactions, when it has any.
    pub witnesses: Option<PartSetHeader>,
    /// The seed of the last block, when the application asked for one there.
    pub last_block_seed: Option<BlockSeed>,
    /// The commit of the completed block two heights below, when this is an order that holds one.
    pub completed_commit: Option<Commit>,
    /// The block's ID, computed from its bytes.
    pub id: BlockId,
    pub(crate) last_block_id: BlockId,
}

impl Block {
    /// Decodes a block as nodes read it at a height with these parameters, and checks what needs
    /// no chain state: the header's form, and that it commits to the transactions, the evidence
    /// and the previous commit.
    pub fn decode_at(bytes: &[u8], params: &ConsensusParams) -> Result<Self, ConsensusError> {
        let known = [
            (WITNESS_FIELD, params.commits_to_all()),
            (SEED_FIELD, params.releases_seeds()),
        ];
        let unknown = known.into_iter().filter(|(_, is_known)| !is_known);
        let unknown: Vec<i32> = unknown.map(|(field, _)| field).collect();
        let block: pb::Block = decode_without(bytes, &unknown)?;
        // A field within the seed that a later version gives a meaning would part the releases.
        let seed = block.last_block_seed.clone().map(|seed| pb::Block {
            last_block_seed: Some(seed),
            ..Default::default()
        });
        let is_strange = params.releases_seeds()
            && raw_fields(bytes, SEED_FIELD)? != seed.unwrap_or_default().encode_to_vec();
        if is_strange {
            return Err(ConsensusError::malformed(
                "block",
                "the seed has another encoding",
            ));
        }
        Self::read(block, bytes)
    }

    /// Decodes a block of a height whose parameters are not at hand.
    pub fn decode(bytes: &[u8]) -> Result<Self, ConsensusError> {
        let read = |unknown: &[i32]| Self::read(decode_without(bytes, unknown)?, bytes);
        read(&[]).or_else(|error| {
            let mut older = [
                &[SEED_FIELD][..],
                &[WITNESS_FIELD],
                &[WITNESS_FIELD, SEED_FIELD],
            ]
            .into_iter();
            older.find_map(|unknown| read(unknown).ok()).ok_or(error)
        })
    }

    fn read(block: pb::Block, bytes: &[u8]) -> Result<Self, ConsensusError> {
        let mut header = block
            .header
            .ok_or_else(|| ConsensusError::malformed("block", "no header"))?;
        header.time.get_or_insert(GO_ZERO_TIME);
        let last_block_id = check_header(&header)?;
        if let Some(chain_lock) = &block.core_chain_lock {
            check_core_chain_lock(chain_lock)?;
        }
        let last_commit = Commit::from_proto(
            block
                .last_commit
                .as_ref()
                .ok_or_else(|| ConsensusError::malformed("block", "no last commit"))?,
        )?;
        let completed_commit = match is_order_chain(&header.chain_id) {
            true => decode::<pb::OrderedAhead>(bytes)?.completed_commit,
            false => None,
        };
        let completed_commit = completed_commit
            .as_ref()
            .map(Commit::from_proto)
            .transpose()?;
        let seed = block.last_block_seed.as_ref();
        let last_block_seed = seed.map(BlockSeed::from_proto).transpose()?;
        let transactions = block.data.unwrap_or_default().txs;
        let (evidence, encoded_evidence, evidence_size) = decode_evidence(block.evidence.as_ref())?;

        let commitments = [
            (
                "last commit hash",
                sha256(&last_commit.threshold_block_signature),
                &header.last_commit_hash,
            ),
            (
                "data hash",
                digest::data_hash(&transactions),
                &header.data_hash,
            ),
            (
                "evidence hash",
                digest::evidence_hash(&encoded_evidence),
                &header.evidence_hash,
            ),
        ];
        for (what, expected, got) in commitments {
            if expected.as_slice() != got.as_slice() {
                return Err(ConsensusError::Mismatch(what));
            }
        }

        let id = BlockId {
            hash: digest::header_hash(&header)?.to_vec(),
            part_set_header: digest::block_part_set_header(bytes),
            state_id: digest::state_id_hash(&header).to_vec(),
        };
        Ok(Self {
            header,
            transactions,
            core_chain_lock: block.core_chain_lock,
            last_commit,
            evidence,
            evidence_size,
            witnesses: block
                .witness_part_set_header
                .as_ref()
                .map(PartSetHeader::from_proto),
            last_block_seed,
            completed_commit,
            id,
            last_block_id,
        })
    }

    /// Decodes a block from its complete parts, which need not be cut at the standard size.
    pub fn from_parts(parts: &PartSet, params: &ConsensusParams) -> Result<Self, ConsensusError> {
        Self::of_parts(parts, |bytes| Self::decode_at(bytes, params))
    }

    /// Decodes a block from its complete parts, of a height whose parameters are not at hand.
    pub fn from_stored_parts(parts: &PartSet) -> Result<Self, ConsensusError> {
        Self::of_parts(parts, Self::decode)
    }

    fn of_parts(
        parts: &PartSet,
        decode: impl FnOnce(&[u8]) -> Result<Self, ConsensusError>,
    ) -> Result<Self, ConsensusError> {
        let bytes = parts
            .bytes()
            .ok_or(ConsensusError::Refused("block", "a part is missing"))?;
        let mut block = decode(&bytes)?;
        block.id.part_set_header = parts.header().clone();
        Ok(block)
    }

    /// The block as messages hold it.
    pub fn to_proto(&self) -> pb::Block {
        pb::Block {
            header: Some(self.header.clone()),
            data: Some(pb::Data {
                txs: self.transactions.clone(),
            }),
            evidence: Some(evidence_list(&self.evidence)),
            last_commit: Some(self.last_commit.to_proto()),
            core_chain_lock: self.core_chain_lock.clone(),
            witness_part_set_header: self.witnesses.as_ref().map(PartSetHeader::to_proto),
            last_block_seed: self.last_block_seed.as_ref().map(BlockSeed::to_proto),
        }
    }

    /// The block's time.
    pub fn time(&self) -> Time {
        self.header.time.unwrap_or(GO_ZERO_TIME).into()
    }

    /// The block's height.
    pub fn height(&self) -> i64 {
        self.header.height
    }
}

pub(crate) fn check_header(header: &pb::Header) -> Result<BlockId, ConsensusError> {
    let malformed = |reason: &str| ConsensusError::malformed("header", reason);
    if header.version.unwrap_or_default().block != BLOCK_PROTOCOL {
        return Err(malformed("unsupported block protocol"));
    }
    let chain_id = header.chain_id.as_str();
    let chain_id = chain_id
        .strip_suffix(ORDER_CHAIN_SUFFIX)
        .unwrap_or(chain_id);
    if chain_id.len() > MAX_CHAIN_ID_LEN {
        return Err(malformed("the chain ID is too long"));
    }
    if header.height <= 0 {
        return Err(malformed("the height is not positive"));
    }
    if header.proposer_pro_tx_hash.len() != 32 {
        return Err(malformed("the proposer's proTxHash is not 32 bytes"));
    }
    for hash in [
        &header.last_commit_hash,
        &header.data_hash,
        &header.evidence_hash,
        &header.validators_hash,
        &header.next_validators_hash,
        &header.consensus_hash,
        &header.next_consensus_hash,
        &header.results_hash,
    ] {
        check_hash("header", hash)?;
    }
    let time = header.time.ok_or_else(|| malformed("no time"))?;
    check_timestamp(&time)?;
    BlockId::from_proto(header.last_block_id.as_ref())
}

pub(crate) fn check_core_chain_lock(chain_lock: &pb::CoreChainLock) -> Result<(), ConsensusError> {
    if chain_lock.core_block_height == 0
        || chain_lock.core_block_hash.len() != 32
        || chain_lock.signature.len() != 96
    {
        return Err(ConsensusError::malformed(
            "core chain lock",
            "a field is missing or has the wrong size",
        ));
    }
    Ok(())
}

/// A hash is 32 bytes, or absent.
fn check_hash(what: &'static str, hash: &[u8]) -> Result<(), ConsensusError> {
    if hash.is_empty() || hash.len() == 32 {
        Ok(())
    } else {
        Err(ConsensusError::malformed(what, "a hash is not 32 bytes"))
    }
}

/// The range of times Tenderdash decodes: years 1 to 9999.
pub(crate) fn check_timestamp(time: &Timestamp) -> Result<(), ConsensusError> {
    const FIRST: i64 = -62_135_596_800;
    const END: i64 = 253_402_300_800;
    if (FIRST..END).contains(&time.seconds) && (0..1_000_000_000).contains(&time.nanos) {
        Ok(())
    } else {
        Err(ConsensusError::malformed("time", "out of range"))
    }
}
