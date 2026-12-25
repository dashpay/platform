//! What validators and quorums sign: DIP-7 requests over Tenderdash's canonical messages.

use crate::proto::types::{
    CanonicalBlockId, CanonicalPartSetHeader, CanonicalProposal, CanonicalProposerHeartbeat,
    CanonicalRoundSkip, CanonicalVoteExtension, SignedMsgType, VoteExtension, VoteExtensionType,
};
use prost::Message;

use crate::block::BlockId;
use crate::crypto::sha256;
use crate::{ConsensusError, Proposal, ProposerHeartbeat, VoteType};

/// The most vote extensions Tenderdash verifies in one vote or commit.
pub const MAX_VOTE_EXTENSIONS: usize = 32;

const VOTE_DOMAIN: &str = "dpbvote";
const PROPOSAL_DOMAIN: &str = "dpproposal";
const ROUND_SKIP_DOMAIN: &str = "dpskip";
const HEARTBEAT_DOMAIN: &str = "dphb";
const VOTE_EXTENSION_DOMAIN: &str = "dpevote";
const BLOCK_SEED_DOMAIN: &str = "dpbseed";
const ORDER_VOTE_DOMAIN: &str = "dporder";
const ORDER_PROPOSAL_DOMAIN: &str = "dporderprop";
const ORDER_SKIP_DOMAIN: &str = "dporderskip";
const ORDER_HEARTBEAT_DOMAIN: &str = "dporderhb";
/// What the name of a chain of orders ends with, after the name of the chain whose blocks they are.
/// No other chain may have such a name: it says in which domains validators sign.
pub const ORDER_CHAIN_SUFFIX: &str = "/orders";
/// What the message of a block's seed starts with.
const BLOCK_SEED_MESSAGE: &[u8] = b"dash-platform-block-seed-v1";

/// Something to sign, as Dash Core's signing takes it: a request ID, which names the occasion,
/// and the hash of the message. Both are in the order Dash Core prints them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignItem {
    /// The request ID.
    pub request_id: [u8; 32],
    /// The message's hash.
    pub message_hash: [u8; 32],
}

impl SignItem {
    /// DIP-7's sign hash, which a member of this quorum signs. Tenderdash holds every input in the
    /// order Dash Core prints it, the reverse of the order Dash Core hashes.
    pub fn hash(&self, quorum_type: u8, quorum_hash: &[u8; 32]) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(97);
        bytes.push(quorum_type);
        for hash in [quorum_hash, &self.request_id, &self.message_hash] {
            bytes.extend(hash.iter().rev());
        }
        sha256(&sha256(&bytes))
    }

    fn canonical(request_id: [u8; 32], message: &impl Message) -> Self {
        Self {
            request_id,
            message_hash: sha256(&message.encode_length_delimited_to_vec()),
        }
    }
}

/// The name of the chain that orders the blocks of a chain.
pub fn order_chain_id(chain_id: &str) -> String {
    format!("{chain_id}{ORDER_CHAIN_SUFFIX}")
}

/// The other one of a chain of blocks and the chain of their orders.
pub fn twin_chain_id(chain_id: &str) -> String {
    match chain_id.strip_suffix(ORDER_CHAIN_SUFFIX) {
        Some(blocks) => blocks.to_string(),
        None => order_chain_id(chain_id),
    }
}

/// Whether this names a chain of orders.
pub fn is_order_chain(chain_id: &str) -> bool {
    chain_id.ends_with(ORDER_CHAIN_SUFFIX)
}

/// The domain of a chain's signatures, by whether they are about blocks or about orders.
fn domain(chain_id: &str, of_blocks: &'static str, of_orders: &'static str) -> &'static str {
    match is_order_chain(chain_id) {
        true => of_orders,
        false => of_blocks,
    }
}

/// What a validator signs for a vote, and a quorum for a commit.
pub(crate) fn vote_sign_item(
    chain_id: &str,
    vote_type: VoteType,
    height: i64,
    round: i32,
    block_id: &BlockId,
) -> SignItem {
    let sign_bytes = vote_sign_bytes(chain_id, vote_type.into(), height, round, block_id);
    SignItem {
        request_id: request_id(
            domain(chain_id, VOTE_DOMAIN, ORDER_VOTE_DOMAIN),
            height,
            round,
        ),
        message_hash: sha256(&sign_bytes),
    }
}

/// What a proposer signs for its proposal.
pub(crate) fn proposal_sign_item(chain_id: &str, proposal: &Proposal) -> SignItem {
    let canonical = CanonicalProposal {
        r#type: SignedMsgType::Proposal.into(),
        height: proposal.height,
        round: proposal.round.into(),
        pol_round: proposal.pol_round.into(),
        block_id: (!proposal.block_id.is_nil()).then(|| canonical_block_id(&proposal.block_id)),
        timestamp: Some(proposal.timestamp.into()),
        chain_id: chain_id.to_string(),
        witness_part_set_header: proposal
            .witnesses
            .as_ref()
            .map(|header| CanonicalPartSetHeader {
                total: header.total,
                hash: header.hash.clone(),
            }),
    };
    SignItem::canonical(
        request_id(
            domain(chain_id, PROPOSAL_DOMAIN, ORDER_PROPOSAL_DOMAIN),
            proposal.height,
            proposal.round,
        ),
        &canonical,
    )
}

/// What a validator signs for the seed of a committed block, and a quorum for the seed itself. It
/// names no round, so a block has one seed whichever round decided it.
pub fn block_seed_sign_item(chain_id: &str, height: i64, block_id_hash: &[u8; 32]) -> SignItem {
    let height = height.to_le_bytes();
    let message = [
        BLOCK_SEED_MESSAGE,
        &height,
        block_id_hash,
        // The only part whose length varies comes last.
        chain_id.as_bytes(),
    ];
    SignItem {
        request_id: sha256(&[BLOCK_SEED_DOMAIN.as_bytes(), &height].concat()),
        message_hash: sha256(&message.concat()),
    }
}

/// What validators sign to give up on a round whose proposer is silent.
pub(crate) fn round_skip_sign_item(chain_id: &str, height: i64, round: i32) -> SignItem {
    let canonical = CanonicalRoundSkip {
        r#type: SignedMsgType::RoundSkip.into(),
        height,
        round: round.into(),
        chain_id: chain_id.to_string(),
    };
    let domain = domain(chain_id, ROUND_SKIP_DOMAIN, ORDER_SKIP_DOMAIN);
    SignItem::canonical(request_id(domain, height, round), &canonical)
}

/// What a proposer signs to show that it is alive.
pub(crate) fn heartbeat_sign_item(chain_id: &str, heartbeat: &ProposerHeartbeat) -> SignItem {
    let canonical = CanonicalProposerHeartbeat {
        r#type: SignedMsgType::ProposerHeartbeat.into(),
        height: heartbeat.height,
        round: heartbeat.round.into(),
        sequence: heartbeat.sequence,
        timestamp: Some(heartbeat.timestamp.into()),
        chain_id: chain_id.to_string(),
    };
    let domain = domain(chain_id, HEARTBEAT_DOMAIN, ORDER_HEARTBEAT_DOMAIN);
    let mut request = request_bytes(domain, heartbeat.height, heartbeat.round);
    request.extend_from_slice(&heartbeat.sequence.to_le_bytes());
    SignItem::canonical(sha256(&request), &canonical)
}

/// What a validator signs for the extensions of a vote, and a quorum for those of a commit.
pub(crate) fn extension_sign_items(
    chain_id: &str,
    height: i64,
    round: i32,
    extensions: &[VoteExtension],
) -> Result<Vec<SignItem>, ConsensusError> {
    if extensions.len() > MAX_VOTE_EXTENSIONS {
        return Err(ConsensusError::TooManyVoteExtensions(extensions.len()));
    }
    let mut items = Vec::with_capacity(extensions.len());
    for extension in extensions {
        items.extend(vote_extension_sign_item(
            chain_id, height, round, extension,
        )?);
    }
    Ok(items)
}

/// What a quorum signs for one vote extension of a commit, or nothing for an extension of a type
/// no quorum signs.
fn vote_extension_sign_item(
    chain_id: &str,
    height: i64,
    round: i32,
    extension: &VoteExtension,
) -> Result<Option<SignItem>, ConsensusError> {
    let by_round = || request_id(VOTE_EXTENSION_DOMAIN, height, round);
    Ok(match vote_extension_type(extension)? {
        VoteExtensionType::Default => None,
        VoteExtensionType::ThresholdRecover => {
            let canonical = CanonicalVoteExtension {
                extension: extension.extension.clone(),
                height,
                round: round.into(),
                chain_id: chain_id.to_string(),
                r#type: extension.r#type,
            };
            Some(SignItem::canonical(by_round(), &canonical))
        }
        VoteExtensionType::ThresholdRecoverRaw => {
            let mut message_hash: [u8; 32] =
                extension.extension.as_slice().try_into().map_err(|_| {
                    ConsensusError::malformed("vote extension", "a raw extension is not a hash")
                })?;
            message_hash.reverse();
            // An empty request ID that is present differs from an absent one, as in Tenderdash.
            let request_id = match &extension.sign_request_id {
                Some(id) => {
                    let mut id = sha256(&sha256(id));
                    id.reverse();
                    id
                }
                None => by_round(),
            };
            Some(SignItem {
                request_id,
                message_hash,
            })
        }
    })
}

/// The type of a vote extension, refusing the ones Tenderdash does not know.
pub(crate) fn vote_extension_type(
    extension: &VoteExtension,
) -> Result<VoteExtensionType, ConsensusError> {
    VoteExtensionType::try_from(extension.r#type)
        .map_err(|_| ConsensusError::malformed("vote extension", "unknown type"))
}

fn vote_sign_bytes(
    chain_id: &str,
    vote_type: SignedMsgType,
    height: i64,
    round: i32,
    block_id: &BlockId,
) -> Vec<u8> {
    let (block_hash, state_id) = if block_id.is_nil() {
        (sha256(&[]), sha256(&[]).to_vec())
    } else {
        (block_id_hash(block_id), block_id.state_id.clone())
    };
    let mut bytes = Vec::with_capacity(84 + chain_id.len());
    bytes.extend_from_slice(&i32::from(vote_type).to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&i64::from(round).to_le_bytes());
    bytes.extend_from_slice(&block_hash);
    bytes.extend_from_slice(&state_id);
    bytes.extend_from_slice(chain_id.as_bytes());
    bytes
}

/// The hash of a block's ID that the votes for the block hold.
pub(crate) fn block_id_hash(block_id: &BlockId) -> [u8; 32] {
    sha256(&canonical_block_id(block_id).encode_length_delimited_to_vec())
}

fn canonical_block_id(block_id: &BlockId) -> CanonicalBlockId {
    CanonicalBlockId {
        hash: block_id.hash.clone(),
        part_set_header: Some(CanonicalPartSetHeader {
            total: block_id.part_set_header.total,
            hash: block_id.part_set_header.hash.clone(),
        }),
    }
}

fn request_id(domain: &str, height: i64, round: i32) -> [u8; 32] {
    sha256(&request_bytes(domain, height, round))
}

fn request_bytes(domain: &str, height: i64, round: i32) -> Vec<u8> {
    let mut bytes = domain.as_bytes().to_vec();
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&round.to_le_bytes());
    bytes
}
