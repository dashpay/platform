//! A recorded chain, and an application that answers what the recorded one did.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use platform_consensus::proto::abci::{
    response_verify_vote_extension::VerifyStatus, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use platform_consensus::{decode, ChainState, Time};
use platform_consensus_node::{AppInfo, Application, Chain, Genesis};

use crate::corpus::{self, Record};
use crate::history;

/// The first blocks of a chain.
pub struct RecordedChain {
    /// The records from the first height on.
    pub records: Vec<Record>,
    /// The state before the first block.
    pub first: ChainState,
}

impl RecordedChain {
    /// Reads up to `most` blocks of a corpus.
    pub fn read(directory: &Path, most: usize) -> Result<Self, String> {
        let mut records = Vec::new();
        for file in corpus::files(directory).map_err(|error| error.to_string())? {
            if records.len() >= most {
                break;
            }
            records.extend(corpus::read(&file).map_err(|error| error.to_string())?);
        }
        records.truncate(most);
        let first = records.first().ok_or("an empty corpus")?;
        let first = history::genesis(first).map_err(|error| error.to_string())?;
        Ok(Self { records, first })
    }

    /// How the chain starts.
    pub fn genesis(&self) -> Genesis {
        let state = &self.first;
        Genesis {
            chain: Chain {
                chain_id: state.chain_id.clone(),
                initial_height: state.initial_height,
            },
            time: Time::from(state.last_block_time),
            core_height: state.last_core_chain_locked_height,
            params: state.params.clone(),
            quorum_type: state.validators.quorum_type,
            validators: Some(state.validators.clone()),
            app_state: Vec::new(),
        }
    }

    /// What the application answered to a block.
    pub fn response(&self, height: usize) -> Result<ResponseProcessProposal, String> {
        let record = height.checked_sub(1).and_then(|at| self.records.get(at));
        let record = record.ok_or_else(|| format!("height {height} is not recorded"))?;
        decode(&record.response).map_err(|error| error.to_string())
    }
}

/// The application, as far as the records tell. Clones share the height it committed.
#[derive(Clone)]
pub struct RecordedApp {
    chain: Arc<RecordedChain>,
    height: Arc<AtomicUsize>,
    /// How many blocks it ran.
    runs: Arc<AtomicUsize>,
    refuses_extensions: Arc<AtomicBool>,
}

impl RecordedApp {
    /// The application after a height.
    pub fn new(chain: Arc<RecordedChain>, height: usize) -> Self {
        Self {
            chain,
            height: Arc::new(AtomicUsize::new(height)),
            runs: Arc::default(),
            refuses_extensions: Arc::default(),
        }
    }

    /// Whether to find that the extensions of commits are not those of the blocks.
    pub fn refuse_extensions(&self, refuses: bool) {
        self.refuses_extensions.store(refuses, Ordering::SeqCst);
    }

    /// How many blocks it ran.
    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    /// The last height it committed.
    pub fn height(&self) -> usize {
        self.height.load(Ordering::SeqCst)
    }

    fn check_next(&self, height: i64) -> Result<usize, String> {
        let next = self.height() + 1;
        if height != next as i64 {
            return Err(format!("height {height} comes instead of {next}"));
        }
        Ok(next)
    }
}

impl Application for RecordedApp {
    fn info(&mut self) -> Result<AppInfo, String> {
        let height = self.height();
        let app_hash = match height {
            0 => Vec::new(),
            height => self.chain.response(height)?.app_hash,
        };
        Ok(AppInfo {
            height: height as i64,
            app_hash,
            app_version: 1,
            seed_required: false,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        Ok(ResponseInitChain {
            app_hash: vec![7; 32],
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        _: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        Err("this node proposes nothing".to_string())
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let next = self.check_next(request.height)?;
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.chain.response(next)
    }

    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Err("this node does not vote".to_string())
    }

    fn verify_vote_extension(
        &mut self,
        _: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        Ok(ResponseVerifyVoteExtension {
            status: match self.refuses_extensions.load(Ordering::SeqCst) {
                true => VerifyStatus::Reject,
                false => VerifyStatus::Accept,
            }
            .into(),
        })
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        let next = self.check_next(request.height)?;
        self.height.store(next, Ordering::SeqCst);
        Ok(ResponseFinalizeBlock::default())
    }
}
