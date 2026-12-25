//! The environment of a step: it answers like a small network's node, and records everything.

use platform_consensus::machine::{
    Decided, Env, Halt, Input, Machine, SignRequest, Signatures, Witnessed,
};
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseExtendVote, ResponseFinalizeBlock, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::proto::types::evidence::Sum;
use platform_consensus::proto::types::{DuplicateVoteEvidence, Evidence, EvidenceList};
use platform_consensus::{Block, ChainState, Commit, ConsensusError, PartSet, Time};
use prost::Message;
use sha2::{Digest, Sha256};

use super::driver::Answer;
use super::render::render_chain;
use super::Scenario;
use crate::world::offered;

/// Answers the requests of one step from a scenario.
pub struct Environment<'a> {
    scenario: &'a mut Scenario,
    chain: ChainState,
    requests: Vec<String>,
    answers: Vec<Answer>,
}

fn broken(error: ConsensusError) -> Halt {
    Halt(format!("the made-up application: {error}"))
}

impl<'a> Environment<'a> {
    /// An environment for the machine's next step.
    pub fn new(scenario: &'a mut Scenario, machine: &Machine) -> Self {
        Self {
            chain: machine.chain().as_ref().clone(),
            scenario,
            requests: Vec::new(),
            answers: Vec::new(),
        }
    }

    /// The requests that were made, and the answers they got.
    pub fn finish(self) -> (Vec<String>, Vec<Answer>) {
        (self.requests, self.answers)
    }

    fn request(&mut self, kind: &str, content: &[u8]) {
        self.requests
            .push(format!("{kind} {}", hex::encode(content)));
    }

    fn answer(&mut self, kind: &'static str, parts: &[Vec<u8>]) {
        self.answers.push(Answer {
            kind,
            none: false,
            parts: parts.iter().map(hex::encode).collect(),
        });
    }

    fn refuse(&mut self, kind: &'static str) {
        self.answers.push(Answer {
            kind,
            none: true,
            parts: Vec::new(),
        });
    }

    fn signatures(&mut self, request: &SignRequest<'_>) -> Option<Signatures> {
        if self.scenario.random.below(40) == 0 {
            return None;
        }
        let member = self.scenario.validator?;
        let quorum = self.scenario.world.quorum_of(&self.chain.validators)?;
        match request {
            SignRequest::Proposal(proposal) => {
                let item = proposal.sign_item(&self.chain.chain_id);
                Some(Signatures {
                    signature: quorum.sign(&member, &item)?,
                    extensions: Vec::new(),
                })
            }
            SignRequest::Vote { vote, .. } => {
                let mut vote = (*vote).clone();
                quorum.sign_vote(&self.chain.chain_id, &mut vote)?;
                Some(Signatures {
                    signature: vote.signature,
                    extensions: vote
                        .extensions
                        .into_iter()
                        .map(|extension| extension.signature)
                        .collect(),
                })
            }
            SignRequest::SeedShare { .. } => None,
        }
    }
}

fn evidence_list(evidence: &[DuplicateVoteEvidence]) -> EvidenceList {
    EvidenceList {
        evidence: evidence
            .iter()
            .map(|evidence| Evidence {
                sum: Some(Sum::DuplicateVoteEvidence(evidence.clone())),
            })
            .collect(),
    }
}

impl Env for Environment<'_> {
    fn now(&mut self) -> Result<Time, Halt> {
        Ok(self.scenario.now)
    }

    fn log(&mut self, _input: &Input) -> Result<(), Halt> {
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Halt> {
        self.request("flush", &[]);
        Ok(())
    }

    fn sign(
        &mut self,
        request: SignRequest<'_>,
        _timeout: i64,
    ) -> Result<Option<Signatures>, Halt> {
        let (kind, content) = match &request {
            SignRequest::Proposal(proposal) => {
                ("sign_proposal", proposal.to_proto().encode_to_vec())
            }
            SignRequest::Vote { vote, .. } => ("sign_vote", vote.to_proto().encode_to_vec()),
            SignRequest::SeedShare { commit, .. } => {
                ("sign_seed", commit.to_proto().encode_to_vec())
            }
        };
        self.request(kind, &content);
        let signatures = self.signatures(&request);
        match &signatures {
            Some(signatures) => {
                let mut parts = vec![signatures.signature.clone()];
                parts.extend(signatures.extensions.iter().cloned());
                self.answer(kind, &parts);
            }
            None => self.refuse(kind),
        }
        Ok(signatures)
    }

    fn pending_evidence(
        &mut self,
        max_bytes: i64,
    ) -> Result<(Vec<DuplicateVoteEvidence>, i64), Halt> {
        self.request("pending_evidence", max_bytes.to_string().as_bytes());
        let evidence = self.scenario.evidence.clone();
        let encoded = evidence_list(&evidence).encode_to_vec();
        let size = encoded.len() as i64;
        self.answer("pending_evidence", &[encoded]);
        Ok((evidence, size))
    }

    fn check_evidence(&mut self, evidence: &[DuplicateVoteEvidence]) -> Result<bool, Halt> {
        self.request("check_evidence", &evidence_list(evidence).encode_to_vec());
        let good = evidence.is_empty() || self.scenario.random.below(8) != 0;
        if good {
            self.answer("check_evidence", &[]);
        } else {
            self.refuse("check_evidence");
        }
        Ok(good)
    }

    fn transactions(
        &mut self,
        max_bytes: i64,
        max_gas: i64,
        max_witness_bytes: i64,
    ) -> Result<Vec<Witnessed>, Halt> {
        let limits = format!("{max_bytes} {max_gas} {max_witness_bytes}");
        self.request("transactions", limits.as_bytes());
        let transactions = self.scenario.transactions(true, max_witness_bytes > 0);
        let transactions: Vec<_> = transactions.into_iter().map(offered).collect();
        let each = transactions
            .iter()
            .flat_map(|one| [one.transaction.clone(), one.witness.clone()]);
        self.answer("transactions", &each.collect::<Vec<_>>());
        Ok(transactions)
    }

    fn remove_transaction(&mut self, transaction: &[u8]) -> Result<(), Halt> {
        self.request("remove_transaction", &Sha256::digest(transaction));
        Ok(())
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt> {
        self.request("prepare_proposal", &request.encode_to_vec());
        let app = self.scenario.app.clone();
        let response = app
            .prepare(&mut self.scenario.world, &request)
            .map_err(broken)?;
        self.answer("prepare_proposal", &[response.encode_to_vec()]);
        Ok(response)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt> {
        self.request("process_proposal", &request.encode_to_vec());
        let app = self.scenario.app.clone();
        let response = app
            .process(&mut self.scenario.world, &request)
            .map_err(broken)?;
        self.answer("process_proposal", &[response.encode_to_vec()]);
        Ok(response)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, Halt> {
        self.request("extend_vote", &request.encode_to_vec());
        let response = self.scenario.app.extend(&request);
        self.answer("extend_vote", &[response.encode_to_vec()]);
        Ok(response)
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt> {
        self.request("verify_vote_extension", &request.encode_to_vec());
        let response = self.scenario.app.verify(&request);
        self.answer("verify_vote_extension", &[response.encode_to_vec()]);
        Ok(response)
    }

    fn save_block(
        &mut self,
        block: &Block,
        _parts: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
    ) -> Result<(), Halt> {
        let mut content = block.id.to_proto().encode_to_vec();
        content.extend(commit.to_proto().encode_to_vec());
        if let Some(witnesses) = witnesses {
            content.extend(witnesses.header().to_proto().encode_to_vec());
        }
        self.request("save_block", &content);
        Ok(())
    }

    fn end_height(&mut self, height: i64, response: &ResponseProcessProposal) -> Result<(), Halt> {
        self.request("end_height", height.to_string().as_bytes());
        self.request("response", &response.encode_to_vec());
        Ok(())
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, Halt> {
        self.request("finalize_block", &request.encode_to_vec());
        let response = self.scenario.app.finalize(&request);
        self.answer("finalize_block", &[response.encode_to_vec()]);
        Ok(response)
    }

    fn decided(&mut self, decided: Decided<'_>) -> Result<(), Halt> {
        self.request("decided", render_chain(decided.state).join("\n").as_bytes());
        self.chain = decided.state.clone();
        Ok(())
    }
}
