//! Writes outputs and states as the lines the Go driver writes for its own.

use std::collections::BTreeMap;

use platform_consensus::machine::{EventKind, Machine, Output, Step};
use platform_consensus::proto::consensus as pbc;
use platform_consensus::{
    BitArray, BlockId, ChainState, Message, PartSet, PartSetHeader, Time, VoteSet, VoteType,
};
use prost::Message as _;
use sha2::{Digest, Sha256};

fn digest(content: &[u8]) -> String {
    hex::encode(&Sha256::digest(content)[..8])
}

fn id(block_id: &BlockId) -> String {
    if block_id.is_nil() {
        "nil".to_string()
    } else {
        digest(&block_id.to_proto().encode_to_vec())
    }
}

fn parts(parts: Option<&PartSet>) -> String {
    let Some(parts) = parts else {
        return "none".to_string();
    };
    let header = parts.header();
    let present: String = (0..header.total as usize)
        .map(|index| if parts.present().get(index) { 'x' } else { '_' })
        .collect();
    format!("{}:{} {present}", header.total, hex::encode(&header.hash))
}

fn message(message: &Message) -> String {
    digest(&message.to_proto().encode_to_vec())
}

/// The line for what subscribers hear of an output.
fn event(output: &Output) -> Option<String> {
    let place =
        |name, height, round, step: Step| format!("{name} {height}/{round}/{}", step.name());
    Some(match output {
        Output::NewRoundStep {
            height,
            round,
            step,
            ..
        } => place("NewRoundStep", height, round, *step),
        Output::NewValidBlock {
            height,
            round,
            step,
            is_event: true,
            ..
        } => place("ValidBlock", height, round, *step),
        Output::HasVote(vote) => format!("Vote {}", message(&Message::Vote(vote.clone()))),
        Output::HasCommit(commit) => {
            format!("Commit {}", message(&Message::Commit(commit.clone())))
        }
        Output::Event(event) => {
            let place = place(event.kind.name(), &event.height, &event.round, event.step);
            match &event.kind {
                EventKind::NewRound { pro_tx_hash, index } => {
                    format!("{place} {} {index}", hex::encode(pro_tx_hash))
                }
                EventKind::CompleteProposal(block_id) => format!("{place} {}", id(block_id)),
                _ => place,
            }
        }
        _ => return None,
    })
}

/// The lines for what a step did, by group. Only the order within a group is compared.
pub fn render_outputs(outputs: &[Output]) -> BTreeMap<String, Vec<String>> {
    let mut lines: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for output in outputs {
        if let Some(event) = event(output) {
            lines.entry("events".to_string()).or_default().push(event);
        }
        let (group, line) = match output {
            Output::Enqueue(message) => ("own", hex::encode(message.to_proto().encode_to_vec())),
            Output::Schedule(timeout) => (
                "schedule",
                format!(
                    "{}/{}/{} {}",
                    timeout.height, timeout.round, timeout.step as u8, timeout.duration
                ),
            ),
            Output::NewRoundStep {
                height,
                round,
                step,
                start_time,
                last_commit_round,
            } => (
                "gossip",
                format!(
                    "step {height}/{round}/{} start {} last {last_commit_round}",
                    *step as u8, start_time.0
                ),
            ),
            Output::NewValidBlock {
                height,
                round,
                step: _,
                part_set_header,
                parts,
                is_commit,
                witnesses,
                is_event: _,
            } => {
                let witness_header = witnesses.as_ref().map(|(header, _)| header);
                let witness_parts = witnesses.as_ref().map(|(_, parts)| parts);
                let message = pbc::NewValidBlock {
                    height: *height,
                    round: *round,
                    block_part_set_header: Some(part_set_header.to_proto()),
                    block_parts: Some(parts.to_proto()),
                    is_commit: *is_commit,
                    witness_part_set_header: witness_header.map(PartSetHeader::to_proto),
                    witness_parts: witness_parts.map(BitArray::to_proto),
                };
                (
                    "gossip",
                    format!("valid block {}", digest(&message.encode_to_vec())),
                )
            }
            Output::HasVote(vote) => (
                "gossip",
                format!("vote {}", message(&Message::Vote(vote.clone()))),
            ),
            Output::HasCommit(commit) => (
                "gossip",
                format!("commit {}", message(&Message::Commit(commit.clone()))),
            ),
            Output::Broadcast(content) => ("gossip", format!("broadcast {}", message(content))),
            Output::Relay(content, from) => (
                "gossip",
                format!(
                    "relay {} {}",
                    from.as_ref().map_or("", |peer| &peer.id),
                    message(content)
                ),
            ),
            Output::WatchProposer { silence, duration } => (
                "liveness",
                format!(
                    "watch {}/{} #{} {duration}",
                    silence.height, silence.round, silence.arm
                ),
            ),
            Output::Announce(announcement) => (
                "liveness",
                format!(
                    "announce {}/{} #{} {}",
                    announcement.height,
                    announcement.round,
                    announcement.generation,
                    announcement.interval
                ),
            ),
            Output::StopLiveness => ("liveness", "stop".to_string()),
            // The Go driver knows no such chain.
            Output::Run(run) => ("runs", format!("run #{}", run.number)),
            Output::HurryRun { number, within } => ("runs", format!("hurry #{number} {within}")),
            Output::StopRun => ("runs", "stop".to_string()),
            Output::SignRoundSkip {
                silence,
                index,
                timeout,
            } => (
                "liveness",
                format!(
                    "sign skip {}/{} #{} index {index} {timeout}",
                    silence.height, silence.round, silence.arm
                ),
            ),
            Output::ConflictingVotes(first, second) => (
                "evidence",
                format!(
                    "{} {}",
                    digest(&first.to_proto().encode_to_vec()),
                    digest(&second.to_proto().encode_to_vec())
                ),
            ),
            Output::PeerError(peer) => ("peer_error", format!("{} {}", peer.id, peer.connection)),
            Output::Useful(peer) => ("useful", peer.id.clone()),
            Output::Event(_) => continue,
        };
        lines.entry(group.to_string()).or_default().push(line);
    }
    lines
}

/// The lines for the state between two heights.
pub(super) fn render_chain(chain: &ChainState) -> Vec<String> {
    vec![
        format!(
            "last {} {} {} core {}",
            chain.last_height,
            id(&chain.last_block_id),
            Time::from(chain.last_block_time).0,
            chain.last_core_chain_locked_height
        ),
        format!(
            "app {} {} results {}",
            chain.last_app_version,
            hex::encode(&chain.last_app_hash),
            hex::encode(&chain.last_results_hash)
        ),
        format!(
            "validators {} {} power {}",
            hex::encode(chain.validators.hash()),
            if chain.last_height > 0 {
                hex::encode(chain.last_validators.hash())
            } else {
                "none".to_string()
            },
            chain.validators.total_power()
        ),
        format!(
            "params {}",
            digest(&chain.params.to_proto().encode_to_vec())
        ),
    ]
}

fn votes(name: &str, round: i32, votes: &VoteSet) -> String {
    let each: Vec<String> = (0..votes.present().size())
        .map(|index| match votes.get(index) {
            Some(vote) => digest(&vote.to_proto().encode_to_vec())[..6].to_string(),
            None => "_".to_string(),
        })
        .collect();
    format!(
        "{name} {round} [{}] majority {} any {}",
        each.join(" "),
        votes.majority().map_or("none".to_string(), id),
        votes.has_any_majority()
    )
}

/// The lines for the state of the machine.
pub fn render_state(machine: &Machine) -> Vec<String> {
    let state = machine.state();
    let block = |block: Option<&BlockId>| block.map_or("none".to_string(), id);
    let sidecar = state.witnesses.as_ref();
    let witnesses = sidecar.and_then(|sidecar| sidecar.parts.as_deref());
    let mut lines = vec![
        format!(
            "at {}/{}/{} start {}",
            state.height, state.round, state.step as u8, state.start_time.0
        ),
        format!(
            "flags wait {} immediately {} reported {}",
            state.triggered_precommit_wait, state.propose_immediately, state.transactions_reported
        ),
        format!(
            "block {} parts {}",
            block(state.proposal_block.as_ref().map(|block| &block.id)),
            parts(state.proposal_parts.as_deref())
        ),
        format!(
            "witnesses {}",
            match sidecar.and_then(|sidecar| sidecar.verdict) {
                Some(false) => "bad".to_string(),
                Some(true) => format!("good {}", parts(witnesses)),
                None => parts(witnesses),
            }
        ),
        format!(
            "locked {} {}",
            state.locked_round,
            block(state.locked.as_ref().map(|locked| &locked.id))
        ),
        format!(
            "valid {} {}",
            state.valid_round,
            block(state.valid.as_ref().map(|valid| valid.id()))
        ),
        format!(
            "commit round {} processed {}",
            state.commit_round,
            id(&state.processed_block_id)
        ),
        match state.commit_time {
            Some(time) => format!("commit time {}", time.0),
            None => "commit time none".to_string(),
        },
    ];
    if let Some(proposal) = &state.proposal {
        // A proposal loses its chain lock on the way through the driver, as between nodes.
        let mut proposal = proposal.to_proto();
        proposal.core_chain_lock_update = None;
        lines.push(format!(
            "proposal {} received {}",
            digest(&proposal.encode_to_vec()),
            state.proposal_receive_time.0
        ));
    }
    if state.valid.is_some() {
        lines.push(format!("valid received {}", state.valid_receive_time.0));
    }
    if let Some(commit) = &state.commit {
        lines.push(format!(
            "commit {}",
            digest(&commit.to_proto().encode_to_vec())
        ));
    }
    if let Some(commit) = &state.last_commit {
        lines.push(format!(
            "last commit {}",
            digest(&commit.to_proto().encode_to_vec())
        ));
    }
    if let Some(skip) = &state.round_skip {
        lines.push(format!("skip {}", digest(&skip.to_proto().encode_to_vec())));
    }
    if let Some(uncommitted) = &state.uncommitted {
        let outcome = &uncommitted.outcome;
        lines.push(format!(
            "uncommitted {}/{} {} app {} results {} next {} {}",
            uncommitted.height,
            uncommitted.round,
            uncommitted.processed,
            hex::encode(&outcome.app_hash),
            hex::encode(outcome.results_hash),
            hex::encode(outcome.validators.hash()),
            hex::encode(outcome.params.hash())
        ));
    }
    lines.extend(render_chain(machine.chain()));
    if machine.chain().validators.has_public_keys {
        // The Go side shows the rounds up to sixteen past the last one it follows.
        let shown = machine.votes().round().wrapping_add(16);
        for round in machine.votes().rounds().filter(|round| *round <= shown) {
            for (name, vote_type) in [
                ("prevotes", VoteType::Prevote),
                ("precommits", VoteType::Precommit),
            ] {
                if let Some(set) = machine.votes().get(round, vote_type) {
                    lines.push(votes(name, round, set));
                }
            }
        }
    }
    if let Some((height, round, announcing)) = machine.watched() {
        lines.push(format!("watching {height}/{round} {announcing}"));
    }
    for (round, votes, certified) in machine.round_skip_votes() {
        lines.push(format!("skips {round} {votes} {certified}"));
    }
    lines
}
