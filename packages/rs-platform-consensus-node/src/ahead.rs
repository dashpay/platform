//! Two chains that go on side by side: one decides the order of blocks, the other completes them.
//!
//! Each is a node of its own, with its own store, log and signing record. An order of a height
//! holds the commit of the completed block two heights below, so the orders are never further
//! ahead than that. What a completed block changes about validators and parameters counts three
//! heights later, so that both chains know it in time and from the same block.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::machine::{Input, Order, Witnessed};
use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    ExecTxResult, RequestExtendVote, RequestFinalizeBlock, RequestInitChain,
    RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
    ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, TxRecord, ValidatorSetUpdate,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus::{
    order_chain_id, Block, BlockId, ChainState, Commit, ConsensusError, PartSet, PreviousBlock,
    SignatureScheme, Witnesses,
};
use prost::Message;
use sha2::{Digest, Sha256};

use crate::app::{AppInfo, Application, Chain, Genesis};
use crate::block_seed::SEED_WINDOW;
use crate::mempool::Mempool;
use crate::node::Node;
use crate::space::{Candidate, Space};
use crate::store::Store;

/// How many heights the orders are ahead of the completed block whose commit they hold.
const LAG: i64 = 2;
/// How many completed heights to keep the orders of. A node that catches up needs that of the last
/// completed block, which grows older while it asks for it.
const KEPT_ORDERS: i64 = 64;
/// How many of the last completed blocks a proposer looks at to see how much the validators can run.
const BLOCKS_LOOKED_AT: i64 = 24;
/// How long a proposer may look at transactions, of the time that others wait for its proposal.
const LONGEST_PICK: Duration = Duration::from_millis(100);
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

    /// Adds the members' keys that the completed chain heard of after they were announced, if it is
    /// that far already. A node that starts again needs them before it goes through its log.
    fn add_known_keys(&self, update: &mut ValidatorSetUpdate, height: i64) -> io::Result<()> {
        let known = self.store.own_validators(height)?;
        let Some(known) = known.filter(|known| known.quorum_hash[..] == update.quorum_hash[..])
        else {
            return Ok(());
        };
        let known = known.to_update().validator_updates;
        for member in &mut update.validator_updates {
            if member.pub_key.is_none() {
                let same = known
                    .iter()
                    .find(|one| one.pro_tx_hash == member.pro_tx_hash);
                member.pub_key = same.and_then(|same| same.pub_key.clone());
            }
        }
        Ok(())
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
        let mut validators = announcement.validator_set_update;
        if let Some(update) = &mut validators {
            self.add_known_keys(update, height + 1)?;
        }
        Ok(ResponseProcessProposal {
            status: ProposalStatus::Accept.into(),
            app_hash: completed_mark(&self.block_id(base)?).to_vec(),
            consensus_param_updates: announcement.consensus_param_updates,
            validator_set_update: validators,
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
        let validators = self.store.own_validators(base)?;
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
    /// Picks what goes into a new order from the transactions that wait. The draft holds none of
    /// them. Each one that is taken has to get its room first, and nobody has to look at more of
    /// them once that is over.
    fn pick(
        &self,
        draft: &RequestPrepareProposal,
        waiting: &[Candidate],
        earlier: &Earlier,
        space: &mut Space,
    ) -> Result<Picked, String>;

    /// Whether this node should vote for an order. It is not asked about one that is decided.
    fn check(&self, order: &RequestProcessProposal) -> Result<bool, String>;

    /// Which transactions of an order, by their places, its block had no room for.
    fn crowded_out(&self, _ran: &RanOrder<'_>) -> Result<Vec<usize>, String> {
        Ok(Vec::new())
    }
}

/// An order whose block has run.
#[derive(Debug, Clone, Copy)]
pub struct RanOrder<'a> {
    /// The application's version of the block.
    pub app_version: u64,
    /// The height of both.
    pub height: i64,
    /// The transactions.
    pub transactions: &'a [Vec<u8>],
    /// Their witnesses, or nothing when they are gone.
    pub witnesses: &'a [Vec<u8>],
    /// The code of each one's result, by their places, or nothing for what the block lacks.
    pub results: &'a [Option<u32>],
}

/// The transactions of earlier orders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Earlier {
    /// Those that may not have run yet.
    pub open: Vec<Vec<u8>>,
    /// Those that the last blocks lack, although they had room for them and nobody was short of time.
    pub left_out: Vec<Vec<u8>>,
}

/// What becomes of a transaction that waits when a new order is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// It goes into the order.
    Taken,
    /// It cannot be ordered now. From now on it waits behind the others.
    Refused,
    /// There was no room for it, or no time to look at it.
    Later,
}

/// What goes into a new order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picked {
    /// What becomes of the transactions that wait, one after the other. The rest waits on.
    pub choices: Vec<Choice>,
    /// The newest chain lock of Dash Core.
    pub core_chain_lock: Option<CoreChainLock>,
}

impl Picked {
    /// Takes all transactions that there is room for.
    pub fn all(waiting: &[Candidate], space: &mut Space) -> Vec<Choice> {
        let choices = waiting.iter().map(|one| match space.take(one) {
            true => Choice::Taken,
            false => Choice::Later,
        });
        choices.collect()
    }
}

/// The rules of an application that takes any order.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnyOrder;

impl OrderRules for AnyOrder {
    fn pick(
        &self,
        _: &RequestPrepareProposal,
        waiting: &[Candidate],
        _: &Earlier,
        space: &mut Space,
    ) -> Result<Picked, String> {
        Ok(Picked {
            choices: Picked::all(waiting, space),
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
    mempool: Option<Mempool>,
    /// What the last blocks lack, by their heights.
    left_out: BTreeMap<i64, Vec<Vec<u8>>>,
}

impl Orderer {
    /// The application of a chain of orders that `orders` keeps.
    pub fn new(completed: CompletedChain, orders: Store, rules: Arc<dyn OrderRules>) -> Self {
        Self {
            completed,
            orders,
            rules,
            mempool: None,
            left_out: BTreeMap::new(),
        }
    }

    /// The same with all that waits to pick from. Without it a new order can only hold what a node
    /// offers, which is no more than fits into it. If most of that cannot be ordered, the rest
    /// would wait behind it for nothing.
    pub fn with_mempool(self, mempool: Mempool) -> Self {
        Self {
            mempool: Some(mempool),
            ..self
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

    /// Whether an order has the scheduled version, and nothing twice.
    fn is_possible(&self, order: &RequestProcessProposal) -> io::Result<bool> {
        let version = self.app_version(order.height)?;
        if order.version.is_none_or(|own| own.app != version) {
            return Ok(false);
        }
        let known = self.previous(order.height)?;
        let mut seen: BTreeSet<&[u8]> = known.iter().map(Vec::as_slice).collect();
        Ok(order.txs.iter().all(|tx| seen.insert(tx)))
    }

    /// How many transactions an order should hold at most, by how the last blocks went, and what
    /// they left out. When a block could not be completed with all of its order, the next orders
    /// hold less, or they would all come to nothing in the same way. This is up to each proposer.
    fn look_back(&mut self, height: i64) -> io::Result<(usize, Vec<Vec<u8>>)> {
        let (mut room, mut left_out) = (usize::MAX, Vec::new());
        let first = (height - LAG - BLOCKS_LOOKED_AT).max(self.completed.first_order);
        for height in first..=height - LAG {
            let blocks = (
                self.orders.block(height)?,
                self.completed.store.block(height)?,
            );
            let commit = self.completed.store.seen_commit(height)?;
            let response = self.completed.store.response(height)?;
            let ((Some((order, _)), Some((block, _))), Some(commit), Some(response)) =
                (blocks, commit, response)
            else {
                continue;
            };
            let (ordered, kept) = (order.transactions.len(), block.transactions.len());
            room = match commit.round > 0 && kept < ordered {
                true => (ordered.min(room) / 4).max(1),
                false => room.saturating_mul(2),
            };
            if let Some(known) = self.left_out.get(&height) {
                left_out.extend(known.iter().cloned());
            } else if commit.round == 0 && kept < ordered {
                // The witnesses may be gone already.
                let witnesses = match self.orders.witnesses(&order) {
                    Ok(Witnesses::Held(witnesses)) => witnesses,
                    _ => Vec::new(),
                };
                let codes = response.tx_results.iter().map(|one| one.code);
                let in_block: BTreeMap<_, _> = block.transactions.iter().zip(codes).collect();
                let results = order
                    .transactions
                    .iter()
                    .map(|tx| in_block.get(tx).copied());
                let ran = RanOrder {
                    app_version: order.header.version.as_ref().map_or(0, |own| own.app),
                    height,
                    transactions: &order.transactions,
                    witnesses: &witnesses,
                    results: &results.collect::<Vec<_>>(),
                };
                let missing = left_out_of(self.rules.as_ref(), &ran);
                let missing = missing.map_err(io::Error::other)?;
                left_out.extend(missing.iter().cloned());
                self.left_out.insert(height, missing);
            }
        }
        self.left_out = self.left_out.split_off(&first);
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

/// Those transactions of an order that its block lacks although it had room for them.
fn left_out_of(rules: &dyn OrderRules, ran: &RanOrder<'_>) -> Result<Vec<Vec<u8>>, String> {
    let crowded_out = rules.crowded_out(ran)?;
    let missing = ran.transactions.iter().zip(ran.results).enumerate();
    let missing =
        missing.filter(|(place, (_, result))| result.is_none() && !crowded_out.contains(place));
    Ok(missing.map(|(_, (tx, _))| tx.clone()).collect())
}

/// The transactions of a new order, no more than `count`, and its chain lock.
fn fill_order(
    rules: &dyn OrderRules,
    mempool: Option<&Mempool>,
    mut draft: RequestPrepareProposal,
    earlier: &Earlier,
    count: usize,
) -> Result<(Vec<TxRecord>, Option<CoreChainLock>), String> {
    let offered = std::mem::take(&mut draft.txs);
    let mut witnesses = std::mem::take(&mut draft.witnesses).into_iter();
    let (max_bytes, max_witness_bytes) = (draft.max_tx_bytes, draft.max_witness_bytes);
    let (mut waiting, space) = match mempool {
        Some(mempool) => (
            mempool.sorted(),
            Space::new(max_bytes, mempool.max_gas(), max_witness_bytes).within(LONGEST_PICK),
        ),
        None => {
            let waiting = offered.iter().map(|transaction| Candidate {
                offered: Arc::new(Witnessed {
                    transaction: transaction.clone(),
                    witness: witnesses.next().unwrap_or_default(),
                }),
                gas: 0,
                may_have_place: false,
                is_for_few: false,
            });
            let space = Space::new(max_bytes, -1, max_witness_bytes);
            (waiting.collect(), space)
        }
    };
    let open: BTreeSet<&Vec<u8>> = earlier.open.iter().collect();
    waiting.retain(|one| !open.contains(&one.offered.transaction));

    let mut space = space.for_at_most(count);
    let picked = rules.pick(&draft, &waiting, earlier, &mut space)?;
    let chosen = |choice| {
        let judged = waiting.iter().zip(&picked.choices);
        judged
            .filter(move |(_, own)| **own == choice)
            .map(|(one, _)| one.offered.as_ref())
    };
    if let Some(mempool) = mempool {
        mempool.put_last(chosen(Choice::Refused).map(|one| one.transaction.as_slice()));
    }
    let offered: BTreeSet<Vec<u8>> = offered.into_iter().collect();
    let records = chosen(Choice::Taken).map(|one| TxRecord {
        action: match offered.contains(&one.transaction) {
            true => TxAction::Unmodified.into(),
            false => TxAction::Added.into(),
        },
        tx: one.transaction.clone(),
        witness: one.witness.clone(),
    });
    Ok((records.collect(), picked.core_chain_lock))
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
        let (room, left_out) = self.look_back(request.height).map_err(text)?;
        let earlier = Earlier {
            open: known.into_iter().collect(),
            left_out,
        };
        let app_version = self.app_version(request.height).map_err(text)?;
        request.version.get_or_insert_default().app = app_version;
        let (tx_records, core_chain_lock_update) = fill_order(
            self.rules.as_ref(),
            self.mempool.as_ref(),
            request,
            &earlier,
            room,
        )?;
        Ok(ResponsePrepareProposal {
            app_hash: answer.app_hash,
            tx_results: vec![ExecTxResult::default(); tx_records.len()],
            tx_records,
            consensus_param_updates: answer.consensus_param_updates,
            validator_set_update: answer.validator_set_update,
            app_version,
            core_chain_lock_update,
            ..Default::default()
        })
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let mut answer = self.completed.answer(request.height).map_err(text)?;
        if !self.is_possible(&request).map_err(text)? {
            answer.status = ProposalStatus::Reject.into();
        }
        answer.tx_results = vec![ExecTxResult::default(); request.txs.len()];
        Ok(answer)
    }

    fn check_order(&mut self, request: &RequestProcessProposal) -> Result<bool, String> {
        // The rules know nothing of versions but the scheduled one, and whatever they fail at ends
        // the node, again after each restart.
        Ok(self.is_possible(request).map_err(text)? && self.rules.check(request)?)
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
        // Block by block, so that there is little to do when it is this node's turn.
        self.look_back(request.height).map_err(text)?;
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
    /// Later: this node began with a snapshot, and does not know yet what the blocks before it
    /// settled for the next orders. After a few more blocks it knows all from its own.
    Wait,
}

/// How the orders of a node go on after the last completed block. Those that end below it are of no
/// use: nobody has to keep the ones in between.
pub fn order_start(
    completed: &ChainState,
    blocks: &Store,
    orders: &Store,
    bls: &dyn SignatureScheme,
) -> io::Result<OrderStart> {
    let first = completed.params.ordered_from;
    let oldest = (completed.last_height - LAG).max(first - 1);
    for height in oldest.max(completed.initial_height)..=completed.last_height {
        if blocks.response(height)?.is_none() {
            return Ok(OrderStart::Wait);
        }
    }
    let mut genesis = order_genesis(completed);
    genesis.chain.initial_height = first;
    if completed.next_height() <= first {
        return Ok(OrderStart::Go(Box::new(genesis)));
    }
    let stored = orders.range()?;
    // The state takes a while to read, as its keys are checked.
    if stored.is_none_or(|(_, last)| last < completed.last_height) {
        return Ok(OrderStart::Fetch(completed.last_height));
    }
    let mut state = orders.state(bls)?;
    if let Some(state) = &mut state {
        if learn_keys(state, completed) {
            orders.save_state(state)?;
        }
    }
    // The state after the last order may not have reached the disk before the power went. It follows
    // from the order.
    let reached = state
        .zip(stored)
        .map(|(state, (_, last))| state.next_height().min(last));
    Ok(
        match reached.is_some_and(|reached| reached >= completed.last_height) {
            true => OrderStart::Go(Box::new(genesis)),
            false => OrderStart::Fetch(completed.last_height),
        },
    )
}

/// Gives the validators of the orders the keys that the completed chain heard of later. The answer
/// that named them came from an application that did not know them yet. Gives whether some are new.
pub fn learn_keys(orders: &mut ChainState, completed: &ChainState) -> bool {
    let known = [&completed.validators, &completed.last_validators];
    let own = [&mut orders.validators, &mut orders.last_validators];
    let mut is_new = false;
    for own in own {
        is_new |= known.iter().any(|known| own.learn_keys(known));
    }
    is_new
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
        is_seed_due: false,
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

/// What to tell a node when the other chain has reached a height, if it waits for that or for the
/// seed of the last block, or does not know yet that it has to be careful there.
pub fn ready_input(node: &Node, reached: i64, is_careful: bool) -> io::Result<Option<Input>> {
    let machine = node.machine();
    let is_news = is_careful && machine.is_completing() && !machine.is_careful();
    if !machine.is_waiting() && !is_news {
        return Ok(None);
    }
    let height = machine.state().height;
    let is_reached = match (machine.is_ordering(), machine.is_completing()) {
        (true, _) => reached >= height - LAG,
        (_, true) => reached >= height,
        _ => true,
    };
    let is_ready = is_reached && has_seed(node)?;
    Ok(is_ready.then_some(Input::Ready { height, is_careful }))
}

/// Whether the seed of the last block is on disk, if the next one has to carry it. Whoever is behind
/// takes it from that block, where it proves itself: the others may not pass it on any more.
fn has_seed(node: &Node) -> io::Result<bool> {
    let (machine, store) = (node.machine(), node.store());
    let chain = machine.chain();
    if !chain.is_seed_due || store.block_seed(chain.last_height)?.is_some() {
        return Ok(true);
    }
    let block = machine.state().proposal_block.as_ref();
    let seed = block.and_then(|block| block.last_block_seed.as_ref());
    let Some(seed) = seed.filter(|seed| node.is_seed_good(seed)) else {
        return Ok(false);
    };
    store.save_block_seed(seed, SEED_WINDOW)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use platform_consensus::proto::abci::{Announcement, ResponseCheckTx};
    use platform_consensus::proto::types as pb;
    use platform_consensus::proto::version::Consensus;
    use platform_consensus::{ConsensusParams, Validator, ValidatorSet};

    use super::*;
    use crate::database::{Database, MemoryDatabase, Write};
    use crate::mempool::{MempoolSettings, Party};
    use crate::store::{key, BlockMeta, LAST, META};

    /// Refuses whatever starts with an `x`.
    struct NoX;

    impl OrderRules for NoX {
        fn pick(
            &self,
            _: &RequestPrepareProposal,
            waiting: &[Candidate],
            _: &Earlier,
            space: &mut Space,
        ) -> Result<Picked, String> {
            let choices = waiting.iter().map(|one| {
                let is_refused = one.offered.transaction.starts_with(b"x");
                match is_refused || space.take(one) {
                    true if is_refused => Choice::Refused,
                    true => Choice::Taken,
                    false => Choice::Later,
                }
            });
            Ok(Picked {
                choices: choices.collect(),
                core_chain_lock: None,
            })
        }

        fn check(&self, _: &RequestProcessProposal) -> Result<bool, String> {
            Ok(true)
        }

        /// It has room for the first two.
        fn crowded_out(&self, ran: &RanOrder<'_>) -> Result<Vec<usize>, String> {
            Ok((2..ran.transactions.len()).collect())
        }
    }

    #[test]
    fn should_not_count_as_left_out_what_a_block_had_no_room_for() {
        let ordered = [b"a", b"b", b"c", b"d"].map(|one| one.to_vec());
        let left_out = |kept: &[&[u8]]| {
            let results = ordered
                .iter()
                .map(|one| kept.contains(&&one[..]).then_some(0));
            let ran = RanOrder {
                app_version: 18,
                height: 3,
                transactions: &ordered,
                witnesses: &[],
                results: &results.collect::<Vec<_>>(),
            };
            left_out_of(&NoX, &ran).unwrap()
        };
        assert_eq!(left_out(&[b"a", b"c"]), [b"b"]);
        assert_eq!(left_out(&[]), [b"a", b"b"]);
        assert!(left_out(&[b"a", b"b"]).is_empty());
    }

    fn waiting(mempool: &Mempool) -> Vec<String> {
        let list = mempool.list().into_iter();
        list.map(|one| String::from_utf8_lossy(&one.transaction).into_owned())
            .collect()
    }

    #[test]
    fn should_look_behind_what_cannot_be_ordered() {
        let mempool = Mempool::new(MempoolSettings::default(), 1);
        for transaction in ["x1", "x2", "x3", "a", "b", "c", "d"] {
            let offered = Witnessed::from(transaction.as_bytes().to_vec());
            let answer = ResponseCheckTx {
                sender: transaction.to_string(),
                ..Default::default()
            };
            assert_eq!(mempool.insert(offered, None, Ok(answer), 0), Ok(true));
        }
        // There is room for three of them.
        let draft = RequestPrepareProposal {
            max_tx_bytes: 10,
            txs: vec![b"x1".to_vec(), b"x2".to_vec(), b"x3".to_vec()],
            ..Default::default()
        };
        let earlier = Earlier {
            open: vec![b"b".to_vec()],
            left_out: Vec::new(),
        };
        let fill = |mempool, count| {
            let filled = fill_order(&NoX, mempool, draft.clone(), &earlier, count);
            let records = filled.unwrap().0.into_iter();
            records.map(|one| one.tx).collect::<Vec<_>>()
        };
        assert!(fill(None, 9).is_empty(), "it knows of nothing else");
        assert_eq!(fill(Some(&mempool), 2), [b"a", b"c"]);
        assert_eq!(waiting(&mempool), ["a", "b", "c", "d", "x1", "x2", "x3"]);
        assert_eq!(fill(Some(&mempool), 9), [b"a", b"c", b"d"]);
        assert!(fill(Some(&mempool), 0).is_empty());

        // They are still found by their hash and their sender.
        mempool.checked_again(b"x1", Party::default(), ResponseCheckTx::default());
        assert!(mempool.discard(&Sha256::digest(b"x1").into()));
        assert_eq!(mempool.size(), (6, 8));
    }

    struct No;

    impl SignatureScheme for No {
        fn verify(&self, _: &[u8], _: &[u8; 32], _: &[u8]) -> bool {
            false
        }
        fn recover_signature(
            &self,
            _: &[([u8; 32], [u8; 96])],
        ) -> Result<[u8; 96], ConsensusError> {
            unimplemented!()
        }
        fn recover_public_key(
            &self,
            _: &[([u8; 32], [u8; 48])],
        ) -> Result<[u8; 48], ConsensusError> {
            unimplemented!()
        }
    }

    fn version(app: u64) -> Consensus {
        Consensus { block: 14, app }
    }

    fn store_with_metas(heights: std::ops::Range<i64>) -> Store {
        let metas = heights.map(|height| {
            let meta = BlockMeta {
                header: Some(pb::Header {
                    version: Some(version(17)),
                    ..Default::default()
                }),
                ..Default::default()
            };
            Write::Put(key(META, height), meta.encode_to_vec())
        });
        let database = MemoryDatabase::default();
        database.write(metas.collect(), false).unwrap();
        Store::new(Arc::new(database))
    }

    #[test]
    fn should_give_the_third_order_the_version_that_the_last_block_before_them_settled() {
        let completed = CompletedChain {
            store: store_with_metas(1..10),
            first_order: 10,
            bls: Arc::new(No),
        };
        let announces = |app_version| ResponseProcessProposal {
            announcement: Some(Announcement {
                app_version,
                ..Default::default()
            }),
            ..Default::default()
        };
        completed.store.save_response(9, &announces(18)).unwrap();
        completed.store.save_response(10, &announces(0)).unwrap();
        let orderer = Orderer::new(completed, store_with_metas(10..13), Arc::new(NoX));
        assert_eq!(orderer.app_version(10).unwrap(), 17);
        assert_eq!(orderer.app_version(11).unwrap(), 17);
        assert_eq!(orderer.app_version(12).unwrap(), 18);
        assert_eq!(
            orderer.app_version(13).unwrap(),
            17,
            "that of the last order"
        );
    }

    /// Fails at each version but one, as Drive does.
    struct OnlyVersion(u64);

    impl OrderRules for OnlyVersion {
        fn pick(
            &self,
            _: &RequestPrepareProposal,
            _: &[Candidate],
            _: &Earlier,
            _: &mut Space,
        ) -> Result<Picked, String> {
            unimplemented!()
        }

        fn check(&self, order: &RequestProcessProposal) -> Result<bool, String> {
            match order.version.map(|version| version.app) == Some(self.0) {
                true => Ok(true),
                false => Err("an unknown version".to_string()),
            }
        }
    }

    #[test]
    fn should_refuse_an_order_of_another_version_before_the_application_fails_at_it() {
        let completed = CompletedChain {
            store: store_with_metas(1..10),
            first_order: 10,
            bls: Arc::new(No),
        };
        let mut orderer =
            Orderer::new(completed, store_with_metas(1..1), Arc::new(OnlyVersion(17)));
        let mut check = |version| {
            orderer.check_order(&RequestProcessProposal {
                height: 10,
                version,
                ..Default::default()
            })
        };
        assert_eq!(check(Some(version(17))), Ok(true));
        for other in [0, 16, 18, 999, u64::MAX] {
            assert_eq!(check(Some(version(other))), Ok(false), "version {other}");
        }
        assert_eq!(check(None), Ok(false));
    }

    fn nobody() -> ValidatorSet {
        ValidatorSet {
            validators: Vec::new(),
            threshold_public_key: Vec::new(),
            quorum_hash: [1; 32],
            quorum_type: 100,
            voting_power_threshold: 0,
            has_public_keys: false,
        }
    }

    fn completed(last_height: i64, validators: ValidatorSet) -> ChainState {
        ChainState {
            chain_id: "chain".to_string(),
            initial_height: 1,
            last_height,
            last_block_id: BlockId::default(),
            last_block_time: Default::default(),
            last_core_chain_locked_height: 1,
            last_validators: validators.clone(),
            validators,
            params: ConsensusParams {
                ordered_from: 10,
                ..Default::default()
            },
            last_app_version: 1,
            last_app_hash: vec![5; 32],
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        }
    }

    #[test]
    fn should_add_the_keys_that_came_late_to_what_was_announced() {
        let quorum = |quorum_hash, keys: [Option<u8>; 2]| ValidatorSet {
            validators: (1..3)
                .zip(keys)
                .map(|(member, key)| Validator {
                    pro_tx_hash: [member; 32],
                    public_key: key.map(|key| vec![key; 48]),
                    voting_power: 100,
                    node_address: String::new(),
                    only_votes: false,
                })
                .collect(),
            has_public_keys: keys.iter().all(Option::is_some),
            threshold_public_key: vec![7; 48],
            quorum_hash,
            ..nobody()
        };
        let announced = quorum([1; 32], [None, None]).to_update();
        let chain = CompletedChain {
            store: store_with_metas(1..20),
            first_order: 10,
            bls: Arc::new(No),
        };
        let answer = ResponseProcessProposal {
            announcement: Some(Announcement {
                validator_set_update: Some(announced.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };
        chain.store.save_response(12, &answer).unwrap();
        let answered = || chain.answer(14).unwrap().validator_set_update;
        assert_eq!(answered(), Some(announced.clone()), "nobody has them yet");

        let known = quorum([1; 32], [Some(8), Some(9)]);
        let other = quorum([2; 32], [Some(8), Some(9)]);
        let save = |set| chain.store.save_state(&completed(14, set)).unwrap();
        save(other);
        assert_eq!(answered(), Some(announced), "they are of another quorum");
        save(known.clone());
        assert_eq!(answered(), Some(known.to_update()));
    }

    #[test]
    fn should_not_order_after_a_snapshot_before_it_knows_what_was_settled() {
        let completed = |last_height| completed(last_height, nobody());
        let (blocks, orders) = (store_with_metas(1..1), store_with_metas(1..1));
        let start = |last_height| {
            let start = order_start(&completed(last_height), &blocks, &orders, &No);
            match start.unwrap() {
                OrderStart::Go(_) => "go",
                OrderStart::Fetch(height) if height == last_height => "fetch",
                OrderStart::Fetch(_) => "fetch another",
                OrderStart::Wait => "wait",
            }
        };
        // The snapshot is of height 20, and these came after it.
        for height in [21, 22] {
            blocks.save_response(height, &Default::default()).unwrap();
            assert_eq!(start(height), "wait");
        }
        blocks.save_response(23, &Default::default()).unwrap();
        assert_eq!(start(23), "fetch");
        // The orders begin after block 9, whose result is all that counts.
        assert_eq!(start(9), "wait");
        blocks.save_response(9, &Default::default()).unwrap();
        assert_eq!(start(9), "go");
    }

    #[test]
    fn should_keep_few_orders_however_long_witnesses_are_kept() {
        let orders = store_with_metas(1..200).forgetting_all();
        let mut state = completed(199, nobody());
        state.params.witness_retention = 100_000;
        orders.save_state(&state).unwrap();
        let last = Write::Put(LAST.to_vec(), key(META, 199));
        orders.database().write(vec![last], false).unwrap();
        orders.forget(199, 130).unwrap();
        assert_eq!(orders.range().unwrap(), Some((130, 199)));
    }
}
