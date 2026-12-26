//! What a node knows of the round it is in, for people who look into it. As in Tenderdash, clients
//! should not count on what it looks like.

use platform_consensus::machine::RoundState;
use platform_consensus::proto::types::VoteExtension;
use platform_consensus::{
    BitArray, Block, HeightVoteSet, PartSet, Proposal, RoundSkipCertificate, Time, ValidatorSet,
    Vote, VoteSet, VoteType,
};
use platform_consensus_node::{PeerReport, View};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::json;

/// Tenderdash's text for a time that is not known.
const NO_TIME: &str = "0001-01-01T00:00:00Z";

fn time(time: Option<Time>) -> Value {
    match time.filter(|time| *time != Time::default()) {
        Some(time) => json::time(Some(&time.into())).into(),
        None => NO_TIME.into(),
    }
}

fn bits(bits: &BitArray) -> String {
    let bit = |index| if bits.get(index) { 'x' } else { '_' };
    (0..bits.size()).map(bit).collect()
}

fn some_bits(some: Option<&BitArray>) -> Value {
    some.map(bits).into()
}

fn parts(parts: Option<&PartSet>) -> Value {
    parts.map_or(Value::Null, |parts| {
        json!({
            "count/total": format!("{}/{}", parts.count(), parts.header().total),
            "parts_bit_array": bits(parts.present()),
        })
    })
}

fn validators(set: &ValidatorSet) -> Value {
    json!({
        "validators": set.validators.iter().map(json::validator).collect::<Vec<_>>(),
        "threshold_public_key": json::base64(&set.threshold_public_key),
        "quorum_hash": json::hex(&set.quorum_hash),
        "quorum_type": set.quorum_type,
        "has_public_keys": set.has_public_keys,
        "threshold_power": set.voting_power_threshold,
    })
}

fn proposal(proposal: &Proposal) -> Value {
    let update = proposal.core_chain_lock_update.as_ref().map(|update| {
        json!({
            "core_block_height": update.core_block_height.to_string(),
            "core_block_hash": json::base64(&update.core_block_hash),
            "signature": json::base64(&update.signature),
        })
    });
    json!({
        "Type": 32,
        "height": proposal.height.to_string(),
        "round": proposal.round,
        "pol_round": proposal.pol_round,
        "block_id": json::block_id(&proposal.block_id),
        "timestamp": time(Some(proposal.timestamp)),
        "signature": json::base64(&proposal.signature),
        "core_height": proposal.core_chain_locked_height,
        "CoreChainLockUpdate": update,
    })
}

fn round_skip(certificate: &RoundSkipCertificate) -> Value {
    json!({
        "height": certificate.height.to_string(),
        "round": certificate.round,
        "quorum_hash": json::hex(&certificate.quorum_hash),
        "threshold_signature": json::hex(&certificate.signature),
    })
}

/// The first bytes of something long.
fn fingerprint(bytes: &[u8]) -> String {
    let mut first = [0; 6];
    let length = bytes.len().min(first.len());
    first[..length].copy_from_slice(&bytes[..length]);
    json::hex(&first)
}

fn extensions_fingerprint(extensions: &[VoteExtension]) -> String {
    if extensions.is_empty() {
        return fingerprint(&[]);
    }
    let mut digest = Sha256::new();
    for extension in extensions {
        let kind = extension.r#type.to_be_bytes();
        let start = kind.iter().take_while(|byte| **byte == 0).count();
        digest.update(&kind[start..]);
        digest.update(&extension.extension);
    }
    fingerprint(&digest.finalize())
}

fn vote(vote: &Vote) -> String {
    let kind = match vote.vote_type {
        VoteType::Prevote => "Prevote",
        VoteType::Precommit => "Precommit",
    };
    let block = match vote.block_id.is_nil() {
        true => "nil-Vote".to_string(),
        false => fingerprint(&vote.block_id.hash),
    };
    format!(
        "Vote{{{}:{} {}/{:02}/{kind}({block}) {} {}}}",
        vote.index,
        fingerprint(&vote.pro_tx_hash),
        vote.height,
        vote.round,
        fingerprint(&vote.signature),
        extensions_fingerprint(&vote.extensions),
    )
}

/// Each vote, and how many there are.
fn tally(votes: Option<&VoteSet>) -> (Vec<String>, String) {
    let Some(votes) = votes else {
        return (Vec::new(), "nil-VoteSet".to_string());
    };
    let size = votes.present().size();
    let text = |index| {
        votes
            .get(index)
            .map_or("Vote{absent}".to_string(), |one| vote(one))
    };
    let (power, total) = votes.power();
    let count = format!(
        "BA{{{size}:{}}} {power}/{total} = {:.2}",
        bits(votes.present()),
        power as f64 / total as f64,
    );
    ((0..size).map(text).collect(), count)
}

fn votes(votes: &HeightVoteSet, can_check: bool) -> Value {
    let rounds = (0..=votes.round()).map(|round| {
        // Votes are of no use to a node that cannot check them, so Tenderdash keeps no sets.
        let of = |votes: Option<_>| tally(votes.filter(|_| can_check));
        let (prevotes, prevote_bits) = of(votes.prevotes(round));
        let (precommits, precommit_bits) = of(votes.precommits(round));
        json!({
            "round": round,
            "prevotes": prevotes,
            "prevotes_bit_array": prevote_bits,
            "precommits": precommits,
            "precommits_bit_array": precommit_bits,
        })
    });
    rounds.collect()
}

fn height_votes(view: &View) -> Value {
    votes(&view.votes, view.chain.validators.has_public_keys)
}

fn block(block: Option<&Block>) -> Value {
    block.map(json::block).into()
}

fn locked(state: &RoundState) -> Option<(&Block, &PartSet)> {
    let held = state.locked.as_ref()?.block.as_ref()?;
    Some((held.block.as_ref(), held.parts.as_ref()))
}

/// The state of the round, except for what the application made of the proposal.
pub(crate) fn round_state(view: &View) -> Value {
    let state = &view.state;
    let chain = &view.chain;
    let locked = locked(state);
    let valid = state.valid.as_ref();
    json!({
        "height": state.height,
        "round": state.round,
        "step": state.step as u8,
        "start_time": time(Some(state.start_time)),
        "commit_time": time(state.commit_time),
        "validators": validators(&chain.validators),
        "ProposerSelector": {},
        "proposal": state.proposal.as_ref().map(proposal),
        "proposal_receive_time": time(Some(state.proposal_receive_time)),
        "proposal_block": block(state.proposal_block.as_deref()),
        "proposal_block_parts": parts(state.proposal_parts.as_deref()),
        "locked_round": state.locked_round,
        "locked_block": block(locked.map(|(block, _)| block)),
        "locked_block_parts": parts(locked.map(|(_, parts)| parts)),
        "commit": state.commit.as_deref().map(json::commit),
        "valid_round": state.valid_round,
        "valid_block": block(valid.map(|valid| valid.block.as_ref())),
        "valid_block_time": time(Some(state.valid_receive_time)),
        "valid_block_parts": parts(valid.map(|valid| valid.parts.as_ref())),
        "votes": height_votes(view),
        "commit_round": state.commit_round,
        "last_commit": state.last_commit.as_deref().map(json::commit),
        "last_validators": validators(&chain.last_validators),
        "triggered_timeout_precommit": state.triggered_precommit_wait,
        "propose_next_block_immediately": state.propose_immediately,
        "round_skip": state.round_skip.as_ref().map(round_skip),
        "txs_reported": state.transactions_reported,
    })
}

/// The state of the round in a few words.
pub(crate) fn short_round_state(view: &View) -> Value {
    let state = &view.state;
    let hash =
        |block: Option<&Block>| block.map_or(String::new(), |block| json::hex(&block.id.hash));
    let locked = state
        .locked
        .as_ref()
        .map(|locked| json::hex(&locked.id.hash));
    let index = view.chain.proposer_index(state.round).ok();
    let proposer = index.and_then(|index| {
        let validator = view.chain.validators.validators.get(index)?;
        Some(json::proposer(&validator.pro_tx_hash, index))
    });
    json!({
        "height/round/step": format!("{}/{}/{}", state.height, state.round, state.step as u8),
        "start_time": time(Some(state.start_time)),
        "proposal_block_hash": hash(state.proposal_block.as_deref()),
        "locked_block_hash": locked.unwrap_or_default(),
        "valid_block_hash": hash(state.valid.as_ref().map(|valid| valid.block.as_ref())),
        "height_vote_set": height_votes(view),
        "proposer": proposer,
    })
}

/// What a peer is thought to have. This node keeps no statistics of its peers.
pub(crate) fn peer_state(peer: &PeerReport) -> Value {
    let at = &peer.at;
    json!({
        "round_state": {
            "height": at.height,
            "round": at.round,
            "step": at.step,
            "proposal": at.has_proposal,
            "proposal_block_part_set_header": {
                "total": at.part_set_header.total,
                "hash": json::hex(&at.part_set_header.hash),
            },
            "proposal_block_parts": some_bits(at.parts.as_ref()),
            "proposal_pol_round": at.pol_round,
            "proposal_pol": some_bits(at.pol.as_ref()),
            "prevotes": some_bits(at.prevotes.as_ref()),
            "precommits": some_bits(at.precommits.as_ref()),
            "has_commit": at.has_commit,
        },
        "ProTxHash": json::hex(&peer.pro_tx_hash),
    })
}
