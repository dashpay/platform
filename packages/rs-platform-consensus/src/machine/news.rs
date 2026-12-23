//! Which inputs change anything. Only those are logged: anybody can send any number of the
//! others.

use super::{Input, Machine, Peer, Stop};
use crate::{Message, Part, PartSet};

fn lacks(parts: Option<&PartSet>, part: &Part) -> bool {
    parts.is_some_and(|parts| parts.lacks(part) == Ok(true))
}

impl Machine {
    /// Whether an input can change the state. A peer's message does not when it is wrong, or when
    /// this node has it already or has no use for it.
    pub(super) fn is_news(&self, input: &Input) -> bool {
        match input {
            Input::Message {
                message,
                from: Some(peer),
                ..
            } => self.is_new_message(message, peer),
            Input::PeerMajority {
                peer,
                height,
                round,
                vote_type,
                ..
            } => {
                let votes = self.votes.get(*round, *vote_type);
                *height == self.state.height && votes.is_some_and(|votes| votes.takes_claim(peer))
            }
            _ => true,
        }
    }

    fn is_new_message(&self, message: &Message, peer: &Peer) -> bool {
        let state = &self.state;
        match message {
            Message::Vote(vote) => self.votes.is_news(self.electorate(), vote),
            Message::Proposal(proposal) => {
                let is_awaited = state.proposal.is_some() && self.waiting_for_transactions();
                let checked = self.judge_proposal(proposal.clone());
                is_awaited || !matches!(checked, Ok(None) | Err(Stop::Refused(_)))
            }
            Message::BlockPart { height, part, .. } => {
                *height == state.height && lacks(state.proposal_parts.as_deref(), part)
            }
            Message::WitnessPart { height, part, .. } => {
                let sidecar = state.witnesses.as_ref();
                let sidecar = sidecar.filter(|sidecar| sidecar.verdict.is_none());
                let parts = sidecar.and_then(|sidecar| sidecar.parts.as_deref());
                *height == state.height && lacks(parts, part)
            }
            Message::Commit(commit) => self.is_new_commit(commit, &peer.id),
            Message::RoundSkipCertificate(certificate) => {
                self.wants_round_skip(certificate) && self.verify_round_skip(certificate).is_ok()
            }
            Message::ProposerHeartbeat(_) | Message::RoundSkipVote(_) => true,
        }
    }
}
