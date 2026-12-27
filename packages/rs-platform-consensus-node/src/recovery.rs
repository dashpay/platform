//! Brings the application, the blocks and the state to the same height before a node starts.
//!
//! A decision is stored in this order: the block, the application's answer to it, the
//! application's own commit, and this node's state. A crash in between leaves them one height
//! apart, and an application that lost data can be further behind.

use std::sync::Arc;

use platform_consensus::machine::{Halt, Outcome};
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::{
    CommitInfo, ExtendVoteExtension, RequestFinalizeBlock, RequestInitChain,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseProcessProposal,
};
use platform_consensus::proto::types as pb;
use platform_consensus::{
    abci_misbehavior, Block, BlockId, ChainState, Changes, Commit, PartSet, SignatureScheme,
    ValidatorSet, Witnesses,
};

use crate::app::{AppInfo, Application, Genesis};
use crate::store::Store;

fn halt(reason: impl ToString) -> Halt {
    Halt(reason.to_string())
}

fn app_failed(error: String) -> Halt {
    Halt(format!("the application: {error}"))
}

/// Brings everything to the height of the last stored block, and gives the state after it.
pub(crate) fn synchronize(
    app: &mut dyn Application,
    store: &Store,
    bls: &dyn SignatureScheme,
    genesis: &Genesis,
) -> Result<Arc<ChainState>, Halt> {
    let mut info = app.info().map_err(app_failed)?;
    let mut state = store.state(bls).map_err(halt)?;
    if info.height == 0 {
        let first = start_chain(app, bls, genesis, &mut info)?;
        if state.is_none() {
            store.save_first_state(&first).map_err(halt)?;
            state = Some(first);
        }
    }
    let mut state = state.ok_or_else(|| {
        halt("the application has a chain, and this node lost the state that belongs to it")
    })?;

    // A node that took over a snapshot has a state and no blocks.
    let blocks = store.range().map_err(halt)?;
    let last_block = blocks.map_or(state.last_height, |(_, last)| last);
    if last_block > state.next_height() {
        return Err(halt("there are blocks beyond the state"));
    }
    if last_block < state.last_height {
        return Err(halt("the last blocks of the chain are missing"));
    }
    if info.height > last_block {
        return Err(halt("the application is ahead of the blocks"));
    }
    let after = |height: i64| match height {
        0 => genesis.chain.initial_height,
        height => height + 1,
    };
    let has_blocks = blocks.is_some_and(|(first, _)| after(info.height) >= first);
    if info.height < state.last_height && !has_blocks {
        return Err(halt("the application is behind the first stored block"));
    }

    let mut app_height = info.height;
    while app_height < state.last_height {
        let height = after(app_height);
        info.app_hash = run_again(app, store, bls, genesis, height)?;
        app_height = height;
    }
    if last_block == state.next_height() {
        let committed = (app_height == last_block).then_some(info.app_hash.as_slice());
        let stored = load(store, bls, &state.chain_id, &state.validators, last_block)?;
        // Leaving them out is for blocks this node was told to trust.
        if matches!(stored.witnesses, Witnesses::Omitted) && committed.is_none() {
            let meta = store.meta(last_block).map_err(halt)?;
            if !meta.is_some_and(|meta| meta.omits_witnesses) {
                return Err(halt("the witnesses of the last block are missing"));
            }
        }
        state = finish(app, store, bls, &state, &stored, committed)?;
    } else if info.app_hash != state.last_app_hash {
        return Err(halt(
            "the application's state is not the one the last block led to",
        ));
    }
    Ok(Arc::new(state))
}

/// Starts the chain in the application, and gives the state before the first block.
fn start_chain(
    app: &mut dyn Application,
    bls: &dyn SignatureScheme,
    genesis: &Genesis,
    info: &mut AppInfo,
) -> Result<ChainState, Halt> {
    let params = genesis.params.to_proto();
    let response = app
        .init_chain(RequestInitChain {
            time: Some(genesis.time.into()),
            chain_id: genesis.chain.chain_id.clone(),
            consensus_params: Some(params),
            app_state_bytes: genesis.app_state.clone(),
            initial_height: genesis.chain.initial_height,
            validator_set: genesis.validators.as_ref().map(ValidatorSet::to_update),
            initial_core_height: genesis.core_height,
        })
        .map_err(app_failed)?;
    info.app_hash.clone_from(&response.app_hash);

    let params = genesis
        .params
        .begin(response.consensus_params.as_ref())
        .map_err(halt)?;
    let update = response
        .validator_set_update
        .as_ref()
        .filter(|update| !update.validator_updates.is_empty());
    let validators = match (update, &genesis.validators) {
        (Some(update), _) => {
            ValidatorSet::from_update(bls, update, genesis.quorum_type, &params).map_err(halt)?
        }
        (None, Some(validators)) => validators.update(bls, None, &params).map_err(halt)?,
        (None, None) => return Err(halt("the chain has no validators")),
    };
    Ok(ChainState {
        chain_id: genesis.chain.chain_id.clone(),
        initial_height: genesis.chain.initial_height,
        last_height: 0,
        last_block_id: BlockId::default(),
        last_block_time: response.genesis_time.unwrap_or(genesis.time.into()),
        last_core_chain_locked_height: response.initial_core_height,
        last_validators: validators.clone(),
        validators,
        params,
        last_app_version: 0,
        last_app_hash: response.app_hash,
        last_results_hash: platform_consensus::digest::results_hash(&[]).to_vec(),
        previous: None,
        is_seed_due: false,
    })
}

/// A block in the store, with the commit that decided it.
pub(crate) struct Stored {
    pub(crate) block: Arc<Block>,
    pub(crate) commit: Commit,
    /// The witnesses to run it with.
    pub(crate) witnesses: Witnesses,
}

/// Loads a block and the commit that decided it, which is checked again: its round decides who
/// proposes next.
fn load(
    store: &Store,
    bls: &dyn SignatureScheme,
    chain_id: &str,
    validators: &ValidatorSet,
    height: i64,
) -> Result<Stored, Halt> {
    let missing = || Halt(format!("the block at height {height} is not here"));
    let (block, _) = store.block(height).map_err(halt)?.ok_or_else(missing)?;
    let commit = store
        .seen_commit(height)
        .map_err(halt)?
        .ok_or_else(missing)?;
    validators
        .verify_commit(bls, chain_id, &block.id, height, &commit)
        .map_err(|error| Halt(format!("the stored commit of height {height}: {error}")))?;
    let witnesses = store.witnesses(&block).map_err(halt)?;
    Ok(Stored {
        block,
        commit,
        witnesses,
    })
}

/// Has the application run and commit a block that is behind this node's state.
fn run_again(
    app: &mut dyn Application,
    store: &Store,
    bls: &dyn SignatureScheme,
    genesis: &Genesis,
    height: i64,
) -> Result<Vec<u8>, Halt> {
    let validators = store
        .validators(bls, height)
        .map_err(halt)?
        .ok_or_else(|| Halt(format!("the validators of height {height} are not here")))?;
    let stored = load(store, bls, &genesis.chain.chain_id, &validators, height)?;
    let initial_height = genesis.chain.initial_height;
    let response = process(app, &stored, initial_height, &validators)?;
    if !accepts_extensions(app, &stored)? {
        return Err(halt(REFUSED_EXTENSIONS));
    }
    if response.app_hash != stored.block.header.app_hash {
        return Err(halt(
            "the application reaches another state than the chain did",
        ));
    }
    commit(app, &stored)?;
    Ok(response.app_hash)
}

/// Finishes the decision of a block that is in the store. `committed` is the application's state
/// hash when it committed the block already.
pub(crate) fn finish(
    app: &mut dyn Application,
    store: &Store,
    bls: &dyn SignatureScheme,
    state: &ChainState,
    stored: &Stored,
    committed: Option<&[u8]>,
) -> Result<ChainState, Halt> {
    let height = state.next_height();
    let response = match committed {
        Some(app_hash) => {
            let response = store.response(height).map_err(halt)?;
            response
                .filter(|response| response.app_hash == app_hash)
                .ok_or_else(|| halt("the application committed something else"))?
        }
        None => {
            let response = process(app, stored, state.initial_height, &state.validators)?;
            if !accepts_extensions(app, stored)? {
                return Err(halt(REFUSED_EXTENSIONS));
            }
            response
        }
    };
    let outcome = check_outcome(bls, state, stored, &response)?;
    let mut retain_height = 0;
    if committed.is_none() {
        store.save_response(height, &response).map_err(halt)?;
        retain_height = commit(app, stored)?;
    }
    advance(store, state, stored, outcome, retain_height)
}

const REFUSED_EXTENSIONS: &str = "the application rejects the extensions of a commit";

/// The answer to the block that the application ran last, with the block's hash and its round.
pub(crate) type LastAnswer = Option<(Vec<u8>, i32, ResponseProcessProposal)>;

/// Has the application run and commit the next block, which is stored on the way. Gives nothing
/// when the commit is not good, as no signature says which extensions belong to it. The block is
/// not run again when it comes with another commit then.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    app: &mut dyn Application,
    store: &Store,
    bls: &dyn SignatureScheme,
    state: &ChainState,
    stored: &Stored,
    parts: &PartSet,
    witness_parts: Option<&PartSet>,
    last_answer: &mut LastAnswer,
) -> Result<Option<ChainState>, Halt> {
    let (hash, round) = (&stored.block.id.hash, stored.commit.round);
    let response = match last_answer.take() {
        Some((block, at, response)) if block == *hash && at == round => response,
        _ => process(app, stored, state.initial_height, &state.validators)?,
    };
    if !accepts_extensions(app, stored)? {
        *last_answer = Some((hash.clone(), round, response));
        return Ok(None);
    }
    let outcome = check_outcome(bls, state, stored, &response)?;
    store
        .save_answered_block(
            &stored.block,
            parts,
            &stored.commit,
            witness_parts,
            &response,
        )
        .map_err(halt)?;
    let retain_height = commit(app, stored)?;
    advance(store, state, stored, outcome, retain_height).map(Some)
}

fn check_outcome(
    bls: &dyn SignatureScheme,
    state: &ChainState,
    stored: &Stored,
    response: &ResponseProcessProposal,
) -> Result<Outcome, Halt> {
    let outcome = state.outcome(bls, Changes::from(response)).map_err(halt)?;
    state
        .validate_outcome(&stored.block, &outcome)
        .map_err(halt)?;
    Ok(outcome)
}

fn advance(
    store: &Store,
    state: &ChainState,
    stored: &Stored,
    outcome: Outcome,
    retain_height: i64,
) -> Result<ChainState, Halt> {
    let next = state
        .next(&stored.block, stored.commit.round, outcome)
        .map_err(halt)?;
    store.save_state(&next).map_err(halt)?;
    store
        .forget(next.last_height, retain_height)
        .map_err(halt)?;
    Ok(next)
}

fn process(
    app: &mut dyn Application,
    stored: &Stored,
    initial_height: i64,
    validators: &ValidatorSet,
) -> Result<ResponseProcessProposal, Halt> {
    let Stored {
        block,
        commit,
        witnesses,
    } = stored;
    let request = RequestProcessProposal::from_block(
        block,
        commit.round,
        initial_height,
        validators,
        witnesses.clone(),
    );
    let response = app.process_proposal(request).map_err(app_failed)?;
    if response.status != i32::from(ProposalStatus::Accept) {
        return Err(halt("the application refuses a decided block"));
    }
    Ok(response)
}

/// Whether the application finds the extensions of a commit to be those of the block it ran last.
fn accepts_extensions(app: &mut dyn Application, stored: &Stored) -> Result<bool, Halt> {
    let Stored { block, commit, .. } = stored;
    let extensions = commit
        .threshold_vote_extensions
        .iter()
        .map(|extension: &pb::VoteExtension| ExtendVoteExtension {
            r#type: extension.r#type,
            extension: extension.extension.clone(),
            sign_request_id: extension
                .sign_request_id
                .clone()
                .filter(|id| !id.is_empty()),
        })
        .collect();
    let verdict = app
        .verify_vote_extension(RequestVerifyVoteExtension {
            hash: block.id.hash.clone(),
            validator_pro_tx_hash: Vec::new(),
            height: commit.height,
            round: commit.round,
            vote_extensions: extensions,
        })
        .map_err(app_failed)?;
    Ok(verdict.status == i32::from(VerifyStatus::Accept))
}

/// Has the application commit a block. Gives the height below which it needs none.
fn commit(app: &mut dyn Application, stored: &Stored) -> Result<i64, Halt> {
    let Stored { block, commit, .. } = stored;
    app.finalize_block(RequestFinalizeBlock {
        commit: Some(CommitInfo::from(commit)),
        misbehavior: abci_misbehavior(&block.evidence),
        hash: block.id.hash.clone(),
        height: block.height(),
        round: commit.round,
        block: Some(block.to_proto()),
        block_id: Some(commit.block_id.to_proto()),
    })
    .map(|response| response.retain_height)
    .map_err(app_failed)
}
