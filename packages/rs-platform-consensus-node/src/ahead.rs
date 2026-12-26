//! Two chains that go on side by side: one decides the order of blocks, the other completes them.
//!
//! Each is a node of its own, with its own store, log and signing record. An order of a height
//! holds the commit of the completed block two heights below, so the orders are never further
//! ahead than that. What a completed block changes about validators and parameters counts three
//! heights later, so that both chains know it in time and from the same block.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use platform_consensus::machine::{Input, Order};
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    ExecTxResult, RequestExtendVote, RequestFinalizeBlock, RequestInitChain,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, TxRecord,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus::{
    order_chain_id, Block, BlockId, ChainState, Commit, ConsensusError, PartSet, PreviousBlock,
    SignatureScheme, Witnesses,
};
use prost::Message;
use sha2::{Digest, Sha256};

use crate::app::{AppInfo, Application, Chain, Genesis};
use crate::node::Node;
use crate::store::Store;

/// How many heights the orders are ahead of the completed block whose commit they hold.
const LAG: i64 = 2;
/// How many completed heights to keep the orders of. A node that catches up needs that of the last
/// completed block, which grows older while it asks for it.
const KEPT_ORDERS: i64 = 64;
/// How many of the last completed blocks a proposer looks at to see how much the validators can run.
const BLOCKS_LOOKED_AT: i64 = 16;
/// What the application hash of an order starts with, before it is hashed.
const COMPLETED: &[u8] = b"completed";

/// What one of the two chains needs from the other.
pub trait OtherChain: Send {
    /// The decided order of a height.
    fn order(&mut self, height: i64) -> io::Result<Arc<Order>>;
    /// The commit of a completed block that the order of a height has to hold, if any.
    fn completed_commit(&mut self, height: i64) -> io::Result<Option<Commit>>;
    /// Whether the order of a height may hold this commit of a completed block.
    fn check_completed_commit(&mut self, height: i64, commit: Option<&Commit>) -> io::Result<bool>;
    /// The completed blocks, for a chain of orders. They tell of the heights before its first one.
    fn completed_blocks(&self) -> Option<Store> {
        None
    }
}

fn missing(what: &str, height: i64) -> io::Error {
    io::Error::other(format!("{what} of height {height} is not here"))
}

fn wrong(what: &str) -> io::Error {
    io::Error::other(format!("{what} is not asked for on this chain"))
}

/// The chain of orders, for the chain that completes their blocks.
pub struct OrderedChain(pub Store);

impl OtherChain for OrderedChain {
    fn order(&mut self, height: i64) -> io::Result<Arc<Order>> {
        let block = self.0.block(height)?;
        let (block, _) = block.ok_or_else(|| missing("the order", height))?;
        let witnesses = match self.0.witnesses(&block)? {
            Witnesses::None => Vec::new(),
            Witnesses::Held(witnesses) => witnesses,
            Witnesses::Omitted => return Err(missing("a witness", height)),
        };
        Ok(Arc::new(Order { block, witnesses }))
    }

    fn completed_commit(&mut self, _: i64) -> io::Result<Option<Commit>> {
        Err(wrong("a commit of a completed block"))
    }

    fn check_completed_commit(&mut self, _: i64, _: Option<&Commit>) -> io::Result<bool> {
        Err(wrong("a commit of a completed block"))
    }
}

/// The completed blocks, for the chain that orders the next ones.
#[derive(Clone)]
pub struct CompletedChain {
    /// The completed blocks.
    pub store: Store,
    /// The height of the first order.
    pub first_order: i64,
    /// The signature scheme.
    pub bls: Arc<dyn SignatureScheme>,
}

/// What an order names as the last completed block it knows of.
pub fn completed_mark(block_id: &BlockId) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(COMPLETED);
    hasher.update(block_id.to_proto().encode_to_vec());
    hasher.finalize().into()
}

impl CompletedChain {
    /// The completed block that the order of a height names. The first two name the last block
    /// before them.
    fn base(&self, height: i64) -> i64 {
        (height - LAG).max(self.first_order - 1)
    }

    /// Whether the order of a height is the first one that names its completed block.
    fn holds_commit(&self, height: i64) -> bool {
        height != self.first_order + 1
    }

    fn block_id(&self, height: i64) -> io::Result<BlockId> {
        let meta = self.store.meta(height)?;
        let meta = meta.ok_or_else(|| missing("the completed block", height))?;
        BlockId::from_proto(meta.block_id.as_ref()).map_err(io::Error::other)
    }

    /// What the completed block that an order names changes for the height after the order.
    fn answer(&self, height: i64) -> io::Result<ResponseProcessProposal> {
        let base = self.base(height);
        let announcement = match base == height - LAG {
            true => {
                let response = self.store.response(base)?;
                let response = response.ok_or_else(|| missing("the result", base))?;
                response.announcement.unwrap_or_default()
            }
            false => Default::default(),
        };
        Ok(ResponseProcessProposal {
            status: ProposalStatus::Accept.into(),
            app_hash: completed_mark(&self.block_id(base)?).to_vec(),
            consensus_param_updates: announcement.consensus_param_updates,
            validator_set_update: announcement.validator_set_update,
            ..Default::default()
        })
    }
}

impl OtherChain for CompletedChain {
    fn order(&mut self, _: i64) -> io::Result<Arc<Order>> {
        Err(wrong("an order"))
    }

    fn completed_commit(&mut self, height: i64) -> io::Result<Option<Commit>> {
        if !self.holds_commit(height) {
            return Ok(None);
        }
        let base = self.base(height);
        let commit = self.store.seen_commit(base)?;
        commit.ok_or_else(|| missing("the commit", base)).map(Some)
    }

    fn check_completed_commit(&mut self, height: i64, commit: Option<&Commit>) -> io::Result<bool> {
        let (true, Some(commit)) = (self.holds_commit(height), commit) else {
            return Ok(!self.holds_commit(height) && commit.is_none());
        };
        let base = self.base(height);
        let validators = self.store.validators(self.bls.as_ref(), base)?;
        let validators = validators.ok_or_else(|| missing("the quorum", base))?;
        let meta = self.store.meta(base)?;
        let chain_id = meta
            .and_then(|meta| meta.header)
            .ok_or_else(|| missing("the completed block", base))?
            .chain_id;
        let is_good = validators
            .verify_commit(
                self.bls.as_ref(),
                &chain_id,
                &self.block_id(base)?,
                base,
                commit,
            )
            .is_ok();
        if !is_good {
            return Ok(false);
        }
        // No signature says which extensions belong to the block.
        let own = self.store.seen_commit(base)?;
        let own = own.ok_or_else(|| missing("the commit", base))?;
        let extensions = |commit: &Commit| -> Vec<_> {
            let extensions = commit.threshold_vote_extensions.iter();
            extensions
                .map(|one| {
                    (
                        one.r#type,
                        one.extension.clone(),
                        one.sign_request_id.clone(),
                    )
                })
                .collect()
        };
        Ok(extensions(&own) == extensions(commit))
    }

    fn completed_blocks(&self) -> Option<Store> {
        Some(self.store.clone())
    }
}

/// What the application says of orders. No voter may judge one by the state, on which two could
/// differ.
pub trait OrderRules: Send + Sync {
    /// Picks what goes into a new order from the transactions that wait.
    fn pick(&self, draft: &RequestPrepareProposal, earlier: &Earlier) -> Result<Picked, String>;

    /// Whether this node should vote for an order. It is not asked about one that is decided.
    fn check(&self, order: &RequestProcessProposal) -> Result<bool, String>;
}

/// The transactions of earlier orders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Earlier {
    /// Those that may not have run yet.
    pub open: Vec<Vec<u8>>,
    /// Those that the last blocks lack, although nobody was short of time.
    pub left_out: Vec<Vec<u8>>,
}

/// What goes into a new order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picked {
    /// Whether to take each of the transactions that wait.
    pub is_taken: Vec<bool>,
    /// The newest chain lock of Dash Core.
    pub core_chain_lock: Option<CoreChainLock>,
}

/// The rules of an application that takes any order.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnyOrder;

impl OrderRules for AnyOrder {
    fn pick(&self, draft: &RequestPrepareProposal, _: &Earlier) -> Result<Picked, String> {
        Ok(Picked {
            is_taken: vec![true; draft.txs.len()],
            core_chain_lock: None,
        })
    }

    fn check(&self, _: &RequestProcessProposal) -> Result<bool, String> {
        Ok(true)
    }
}

/// The application of the chain of orders. It runs no transactions: it knows the completed blocks,
/// and judges orders by what the transactions say themselves.
pub struct Orderer {
    completed: CompletedChain,
    orders: Store,
    rules: Arc<dyn OrderRules>,
}

impl Orderer {
    /// The application of a chain of orders that `orders` keeps.
    pub fn new(completed: CompletedChain, orders: Store, rules: Arc<dyn OrderRules>) -> Self {
        Self {
            completed,
            orders,
            rules,
        }
    }

    /// The application's version at a height: that of the last block, unless the completed block
    /// that settles the height announced another one.
    fn app_version(&self, height: i64) -> io::Result<u64> {
        let settled_by = height - LAG - 1;
        // The last block before the orders settled that of the third one.
        if settled_by >= self.completed.first_order - 1 {
            let response = self.completed.store.response(settled_by)?;
            let response = response.ok_or_else(|| missing("the result", settled_by))?;
            let version = response.announcement.unwrap_or_default().app_version;
            if version != 0 {
                return Ok(version);
            }
        }
        let last = match height > self.completed.first_order {
            true => self.orders.meta(height - 1)?,
            false => self.completed.store.meta(height - 1)?,
        };
        let version = last.and_then(|meta| meta.header?.version);
        let version = version.ok_or_else(|| missing("the last block", height - 1))?;
        Ok(version.app)
    }

    /// How many transactions an order should hold at most, by how the last blocks went, and what
    /// they left out. When a block could not be completed with all of its order, the next orders
    /// hold less, or they would all come to nothing in the same way. This is up to each proposer.
    fn look_back(&self, height: i64) -> io::Result<(usize, Vec<Vec<u8>>)> {
        let (mut room, mut left_out) = (usize::MAX, Vec::new());
        let first = (height - LAG - BLOCKS_LOOKED_AT).max(self.completed.first_order);
        for height in first..=height - LAG {
            let blocks = (
                self.orders.block(height)?,
                self.completed.store.block(height)?,
            );
            let commit = self.completed.store.seen_commit(height)?;
            let ((Some((order, _)), Some((block, _))), Some(commit)) = (blocks, commit) else {
                continue;
            };
            let (ordered, kept) = (order.transactions.len(), block.transactions.len());
            room = match commit.round > 0 && kept < ordered {
                true => (ordered.min(room) / 4).max(1),
                false => room.saturating_mul(2),
            };
            if commit.round == 0 && kept < ordered {
                let kept: BTreeSet<_> = block.transactions.iter().collect();
                let missing = order.transactions.iter().filter(|tx| !kept.contains(tx));
                left_out.extend(missing.cloned());
            }
        }
        Ok((room, left_out))
    }

    fn previous(&self, height: i64) -> io::Result<Vec<Vec<u8>>> {
        if height <= self.completed.first_order {
            return Ok(Vec::new());
        }
        let block = self.orders.block(height - 1)?;
        let (block, _) = block.ok_or_else(|| missing("the order", height - 1))?;
        Ok(block.transactions.clone())
    }
}

fn text(error: io::Error) -> String {
    error.to_string()
}

impl Application for Orderer {
    fn info(&mut self) -> Result<AppInfo, String> {
        let bls = self.completed.bls.clone();
        let state = self.orders.state(bls.as_ref()).map_err(text)?;
        // A decided order is all that is to keep.
        let last = self.orders.range().map_err(text)?;
        let state = state.filter(|state| state.last_height > 0);
        let Some((state, (_, last))) = state.zip(last) else {
            return Ok(AppInfo::default());
        };
        Ok(AppInfo {
            height: state.last_height.min(last),
            app_hash: state.last_app_hash,
            app_version: state.last_app_version,
            seed_required: false,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        let first = self.completed.first_order;
        let last = self.completed.block_id(first - 1).map_err(text)?;
        Ok(ResponseInitChain {
            app_hash: completed_mark(&last).to_vec(),
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        mut request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let answer = self.completed.answer(request.height).map_err(text)?;
        let known = self.previous(request.height).map_err(text)?;
        let (mut room, left_out) = self.look_back(request.height).map_err(text)?;
        let earlier = Earlier {
            open: known,
            left_out,
        };
        let app_version = self.app_version(request.height).map_err(text)?;
        request.version.get_or_insert_default().app = app_version;
        let picked = self.rules.pick(&request, &earlier)?;
        if picked.is_taken.len() != request.txs.len() {
            return Err("the rules did not judge every transaction".to_string());
        }
        let witnesses = request.witnesses.into_iter().map(Some);
        let witnesses = witnesses.chain(std::iter::repeat(None));
        let tx_records: Vec<_> = request
            .txs
            .into_iter()
            .zip(witnesses)
            .zip(picked.is_taken)
            .map(|((tx, witness), is_taken)| {
                let is_kept = is_taken && room > 0 && !earlier.open.contains(&tx);
                room -= usize::from(is_kept);
                TxRecord {
                    action: match is_kept {
                        true => TxAction::Unmodified.into(),
                        false => TxAction::Delayed.into(),
                    },
                    tx,
                    witness: witness.unwrap_or_default(),
                }
            })
            .collect();
        let kept = tx_records
            .iter()
            .filter(|record| record.action() == TxAction::Unmodified);
        Ok(ResponsePrepareProposal {
            app_hash: answer.app_hash,
            tx_results: vec![ExecTxResult::default(); kept.count()],
            tx_records,
            consensus_param_updates: answer.consensus_param_updates,
            validator_set_update: answer.validator_set_update,
            app_version,
            core_chain_lock_update: picked.core_chain_lock,
            ..Default::default()
        })
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let mut answer = self.completed.answer(request.height).map_err(text)?;
        let known = self.previous(request.height).map_err(text)?;
        let mut seen: BTreeSet<&[u8]> = known.iter().map(Vec::as_slice).collect();
        let version = self.app_version(request.height).map_err(text)?;
        let is_good = request.txs.iter().all(|tx| seen.insert(tx))
            && request.version.is_some_and(|asked| asked.app == version);
        if !is_good {
            answer.status = ProposalStatus::Reject.into();
        }
        answer.tx_results = vec![ExecTxResult::default(); request.txs.len()];
        Ok(answer)
    }

    fn check_order(&mut self, request: &RequestProcessProposal) -> Result<bool, String> {
        self.rules.check(request)
    }

    fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Ok(ResponseExtendVote::default())
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        let status = match request.vote_extensions.is_empty() {
            true => VerifyStatus::Accept,
            false => VerifyStatus::Reject,
        };
        Ok(ResponseVerifyVoteExtension {
            status: status.into(),
        })
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        Ok(ResponseFinalizeBlock {
            retain_height: (request.height - LAG - KEPT_ORDERS).max(0),
            ..Default::default()
        })
    }
}

/// How a chain of orders goes on.
pub enum OrderStart {
    /// From what is stored, or from its beginning.
    Go(Box<Genesis>),
    /// With the order of this height, which others have.
    Fetch(i64),
}

/// How the orders of a node go on after the last completed block. Those that end below it are of no
/// use: nobody has to keep the ones in between.
pub fn order_start(
    completed: &ChainState,
    orders: &Store,
    bls: &dyn SignatureScheme,
) -> io::Result<OrderStart> {
    let first = completed.params.ordered_from;
    let mut genesis = order_genesis(completed);
    genesis.chain.initial_height = first;
    if completed.next_height() <= first {
        return Ok(OrderStart::Go(Box::new(genesis)));
    }
    let state = orders.state(bls)?;
    let blocks = orders.range()?;
    // The state after the last order may not have reached the disk before the power went. It follows
    // from the order.
    let reached = state
        .zip(blocks)
        .map(|(state, (_, last))| state.next_height().min(last));
    Ok(
        match reached.is_some_and(|reached| reached >= completed.last_height) {
            true => OrderStart::Go(Box::new(genesis)),
            false => OrderStart::Fetch(completed.last_height),
        },
    )
}

/// Lets a chain of orders go on after the order of the last completed block, which a peer gave. Its
/// commit is all that is to check: the quorum that completed the block had decided on it.
pub fn adopt_order(
    completed: &ChainState,
    blocks: &Store,
    orders: &Store,
    bls: &dyn SignatureScheme,
    (block, commit, witnesses): (&[u8], &[u8], Option<&[u8]>),
) -> Result<(), OrderError> {
    let height = completed.last_height;
    let params = blocks.params(height)?;
    let params = params.ok_or_else(|| missing("the parameters", height))?;
    let parts = PartSet::from_bytes(block);
    let block = Block::from_parts(&parts, &params)?;
    let commit = Commit::decode(commit)?;
    let chain_id = order_chain_id(&completed.chain_id);
    let validators = &completed.last_validators;
    validators.verify_commit(bls, &chain_id, &block.id, height, &commit)?;
    let header = &block.header;
    if (header.height, header.time) != (height, Some(completed.last_block_time)) {
        return Err(ConsensusError::Refused("order", "it is not that of the last block").into());
    }
    let witness_parts = match (&block.witnesses, witnesses) {
        (None, _) => None,
        (Some(header), Some(bytes)) => Some(PartSet::from_bytes(bytes))
            .filter(|parts| parts.header() == header)
            .filter(|parts| block.read_witnesses(parts, &params).is_ok()),
        (Some(_), None) => return Err(OrderError::NeedsWitnesses(false)),
    };
    if block.witnesses.is_some() && witness_parts.is_none() {
        return Err(OrderError::NeedsWitnesses(true));
    }
    let proposer = header.proposer_pro_tx_hash.as_slice();
    let state = ChainState {
        chain_id,
        initial_height: completed.params.ordered_from,
        last_height: height,
        last_block_id: block.id.clone(),
        last_block_time: completed.last_block_time,
        last_core_chain_locked_height: header.core_chain_locked_height,
        last_validators: validators.clone(),
        validators: completed.validators.clone(),
        params: completed.params.clone(),
        last_app_version: header.version.unwrap_or_default().app,
        last_app_hash: header.app_hash.clone(),
        last_results_hash: header.results_hash.clone(),
        previous: Some(PreviousBlock {
            proposer: proposer
                .try_into()
                .map_err(|_| ConsensusError::UnknownProposer)?,
            round: commit.round,
            validators_hash: validators.hash(),
        }),
    };
    orders.begin_with(&state, (&block, &parts, &commit), witness_parts.as_ref())?;
    Ok(())
}

/// Why an order of a peer is of no use.
#[derive(Debug, thiserror::Error)]
pub enum OrderError {
    /// It is not good.
    #[error(transparent)]
    Refused(#[from] ConsensusError),
    /// The witnesses of its transactions are missing, or those that came are others.
    #[error("the witnesses of the order are missing")]
    NeedsWitnesses(bool),
    /// The stores of this node fail.
    #[error(transparent)]
    Failed(#[from] io::Error),
}

/// How the chain of orders starts, after the last block that was not ordered ahead.
pub fn order_genesis(last: &ChainState) -> Genesis {
    Genesis {
        chain: Chain {
            chain_id: order_chain_id(&last.chain_id),
            initial_height: last.next_height(),
        },
        time: last.last_block_time.into(),
        core_height: last.last_core_chain_locked_height,
        params: last.params.clone(),
        quorum_type: last.validators.quorum_type,
        validators: Some(last.validators.clone()),
        app_state: Vec::new(),
    }
}

/// What to tell a node when the other chain has reached a height, if it waits for that, or does not
/// know yet that it has to be careful there.
pub fn ready_input(node: &Node, reached: i64, is_careful: bool) -> Option<Input> {
    let machine = node.machine();
    let is_news = is_careful && machine.is_completing() && !machine.is_careful();
    if !machine.is_waiting() && !is_news {
        return None;
    }
    let height = machine.state().height;
    let needed = match machine.is_ordering() {
        true => height - LAG,
        false => height,
    };
    (reached >= needed).then_some(Input::Ready { height, is_careful })
}
