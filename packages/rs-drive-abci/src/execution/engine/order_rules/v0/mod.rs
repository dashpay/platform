mod cost;
pub(super) mod ledger;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::bill::Bill;
use crate::execution::engine::order_rules::run_cost::{
    most_trees, most_weight, usual_limit, RunCost,
};
use crate::execution::engine::order_rules::{
    BlockOrder, Length, OrderChoice, OrderDraft, OrderPick, OrderSpace, Party, Shortage, Standing,
};
use crate::execution::platform_events::state_transition_processing::process_batch::eligible;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
pub(crate) use cost::static_cost;
pub(super) use cost::MOST_MODERATORS;
use dpp::dashcore::ChainLock;
use dpp::state_transition::split_form::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, StateTransitionForm,
};
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::version::{OrderCosts, PlatformVersion};
use drive::drive::system::block_schedule::BlockSchedule;
use ledger::{signer, Ledger, Verdict};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// The part of what an order may cost, one of so many, that goes to transitions which nobody might
/// pay for. A proposer who takes no more keeps an eighth of a block's time at stake.
const DOUBTFUL_SHARE: u64 = 8;

/// The part of what an order may cost, one of so many, up to which a transition that nobody might
/// pay for finds a place kept free, one in each order. Payments, token actions and documents of up
/// to 16 kB are below it; contracts, proofs, batches of several items and documents that expire and
/// have more than one index level are not.
pub(crate) const KEPT_SHARE: u64 = 24;

/// The part of an order, one of so many, that one signer gets while others wait. Nobody can tell for
/// sure that somebody pays for a transition, so nobody may fill an order alone.
const SIGNER_SHARE: u64 = 8;

/// The part of an order, one of so many, that batches of several items get while others wait. After a
/// block had to undo some of them it runs no more, and their time is lost. One of more than that waits
/// for one order in so many as a long transition does, halfway between two of theirs. When its second
/// item fails its sender pays only for what ran, and the time that was counted for the others is lost.
const BATCH_SHARE: u64 = 3;

/// A transition that was left out so often lately waits before it is ordered again.
const MOST_TRIES: usize = 2;

/// How many of the transitions that were left out a proposer looks at, the last ones first. Somebody
/// else may have made them many, and the time for an order is short.
const MOST_BLAMED: usize = 256;

/// One in so many orders has a transition in it that takes nearly all the time that an order may, or
/// more. It can take that of several blocks, so most of the orders are for all others.
pub(super) const LONG_TURNS: u64 = 8;

/// One of so many orders may have one of those that also create many trees which expire. It takes blocks
/// longer to remove them than to create them.
pub(super) const MANY_TREES_TURNS: u64 = 4 * LONG_TURNS;

/// A transition that waits: its place there, what it costs, its bill, and the work of its draws.
type Offer = (usize, StateTransition, RunCost, Option<Arc<Bill>>, u32);

impl<C: CoreRPCLike> Platform<C> {
    pub(super) fn check_order_v0(
        &self,
        core_rpc: &C,
        order: BlockOrder<'_>,
        chain_lock: Option<&ChainLock>,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let costs = costs(platform_version)?;
        let mut cost = 0_u64;
        for (index, transaction) in order.transactions.iter().enumerate() {
            let witness = order.witnesses.get(index).map(Vec::as_slice);
            let transition = decode(transaction, witness, platform_version);
            let Some(transition) = transition.filter(|one| self.is_sound(one, platform_version))
            else {
                tracing::warn!(
                    index,
                    "an order holds something that is no state transition"
                );
                return Ok(false);
            };
            cost += static_cost(
                &transition,
                transaction.len() + witness.map_or(0, <[u8]>::len),
                &costs,
            );
        }
        if cost > costs.limit.into() && order.transactions.len() > 1 {
            tracing::warn!(cost, "an order may take too long to run");
            return Ok(false);
        }
        let Some(chain_lock) = chain_lock else {
            return Ok(true);
        };
        if chain_lock.block_height <= order.core_height {
            return Ok(false);
        }
        match core_rpc.verify_chain_lock(chain_lock) {
            Ok(true) => Ok(true),
            Ok(false) => {
                tracing::warn!(?chain_lock, "Dash Core refuses the chain lock of an order");
                Ok(false)
            }
            Err(error) => {
                tracing::warn!(%error, "Dash Core cannot check the chain lock of an order");
                Ok(false)
            }
        }
    }

    pub(super) fn pick_for_order_v0(
        &self,
        core_rpc: &C,
        draft: OrderDraft<'_>,
        space: &mut dyn OrderSpace,
        platform_version: &PlatformVersion,
    ) -> Result<OrderPick, Error> {
        let costs = costs(platform_version)?;
        let limit = u64::from(costs.limit);
        let height = self.state.load().last_committed_block_height();
        let mut ledger = Ledger::new(&self.drive, height, draft.time_ms, platform_version);
        let left_out = draft.earlier.left_out.iter().rev().take(MOST_BLAMED);
        let mut tries: BTreeMap<&[u8], usize> = BTreeMap::new();
        for transaction in left_out {
            *tries.entry(transaction).or_default() += 1;
        }
        for transaction in tries.keys() {
            let is_known = self.bills.get(&hash_single(transaction)).is_some();
            let transition = decode(transaction, None, platform_version).filter(|_| is_known);
            let Some(transition) = transition else {
                continue;
            };
            let draws = self.draw_work_of(&transition, platform_version)?;
            if draws == 0 {
                tolerate(ledger.blame(&transition))?;
            }
        }
        // The bills go when a block has run, and the state tells from then on what is left. When that
        // happens meanwhile, some who had to pay count as unknown for this order.
        let last_run = self.committed_block_height_guard.load(Ordering::Relaxed);
        let has_run = last_run.saturating_add(1) >= draft.height;
        for transaction in draft.earlier.open {
            let bill = self.bills.get(&hash_single(transaction));
            if let Some(transition) = decode(transaction, None, platform_version) {
                tolerate(match has_run {
                    true => ledger.book_run(&transition),
                    false => ledger.book(&transition, bill.as_deref()),
                })?;
            }
        }

        let draw_limit = self.draw_limit(draft.height, height, platform_version)?;
        let mut draw_work = 0;
        let mut choices = vec![OrderChoice::Later; draft.waiting.len()];
        let mut cost = 0_u64;
        let (mut batches_cost, mut has_large) = (0_u64, false);
        let mut shares: BTreeMap<_, u64> = BTreeMap::new();
        let (mut crowded, mut doubtful) = (Vec::new(), Vec::new());
        // It costs nothing to send more of these, so everybody takes turns: signers, and among those
        // the sponsors that they name. What nobody signed has one turn together.
        let mut doubted: BTreeMap<_, usize> = BTreeMap::new();
        let mut rank = |transition: &StateTransition, bill: Option<&Bill>, is_blamed: bool| {
            let mut count = |payer| {
                let count = doubted.entry(payer).or_default();
                *count += 1;
                *count
            };
            let signer = signer(transition);
            let sponsor = bill.and_then(Bill::sponsor);
            (
                is_blamed,
                count((signer, None)),
                sponsor.map_or(1, |sponsor| count((None, Some(sponsor)))),
            )
        };
        if draft.height.is_multiple_of(LONG_TURNS) {
            let long = self.long_one(
                &draft,
                &tries,
                &mut ledger,
                space,
                &mut choices,
                draw_limit,
                platform_version,
            )?;
            if let Some((index, own, draws)) = long {
                choices[index] = OrderChoice::Taken;
                cost = own;
                draw_work = draws;
            }
        }
        // One of these has a place in each order, however many others pay for sure. It goes after
        // those all the same.
        let place = match cost + limit / KEPT_SHARE <= limit {
            true => self.kept_place(
                &draft,
                &tries,
                &mut ledger,
                space,
                &mut choices,
                platform_version,
            )?,
            false => None,
        };
        let (kept, room) = match &place {
            Some((index, transition, own, bill, _)) => {
                rank(transition, bill.as_deref(), false);
                (Some(*index), limit - own.room(&costs))
            }
            None => (None, limit),
        };
        for (index, waiting) in draft.waiting.iter().enumerate() {
            // Whatever nobody might pay for needs its time too.
            let is_late = !doubtful.is_empty() && space.is_late();
            if cost >= room || is_late || space.is_over() {
                break;
            }
            if waiting.is_long || kept == Some(index) {
                continue;
            }
            let tries = tries.get(waiting.transaction).copied().unwrap_or_default();
            let transition = decode(waiting.transaction, Some(waiting.witness), platform_version);
            let Some(transition) = transition.filter(|one| self.is_sound(one, platform_version))
            else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            let size = waiting.transaction.len() + waiting.witness.len();
            if cost + static_cost(&transition, size, &costs) > room {
                continue;
            }
            let own = self.run_cost_v0(&transition, size, platform_version);
            let Some(own) = tolerate(own)?.filter(|own| !own.is_long(&costs)) else {
                continue;
            };
            // The block would leave out what the next one has no room to draw.
            let draws = self.draw_work_of(&transition, platform_version)?;
            if tries >= MOST_TRIES && draws == 0 {
                choices[index] = OrderChoice::Refused;
                continue;
            }
            if draws > 0 && draw_work + draws > draw_limit {
                continue;
            }
            let bill = self.bills.get(&hash_single(waiting.transaction));
            // A block takes only so many draws, so nobody knows whether the room was missing or
            // somebody who pays.
            if tries > 0 && draws > 0 {
                let is_blamed = is_blamed(&mut ledger, &transition)?;
                let rank = rank(&transition, bill.as_deref(), is_blamed);
                doubtful.push((rank, (index, transition, own, bill, draws)));
                continue;
            }
            let signer = signer(&transition);
            let share = signer.and_then(|signer| shares.get(&signer).copied());
            let has_share =
                share.is_none_or(|share| share + own.room(&costs) <= limit / SIGNER_SHARE);
            let is_batch = eligible(&transition, platform_version);
            if !has_share {
                crowded.push((index, transition, own, bill, draws));
                continue;
            }
            let part = limit / BATCH_SHARE;
            let is_large = is_batch && own.room(&costs) > part;
            let is_too_much = match is_large {
                true => has_large || draft.height % LONG_TURNS != LONG_TURNS / 2,
                false => is_batch && batches_cost + own.room(&costs) > part,
            };
            match judge(&mut ledger, &transition, bill.as_deref())? {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) => {
                    let is_blamed = is_blamed(&mut ledger, &transition)?;
                    let rank = rank(&transition, bill.as_deref(), is_blamed);
                    doubtful.push((rank, (index, transition, own, bill, draws)));
                }
                Verdict::Funded(_) if is_too_much => {
                    crowded.push((index, transition, own, bill, draws));
                }
                Verdict::Funded(booking) => {
                    let own = own.room(&costs);
                    if cost + own <= room && space.take(index) {
                        ledger.enter(booking);
                        cost += own;
                        draw_work += draws;
                        choices[index] = OrderChoice::Taken;
                        has_large |= is_large;
                        if is_batch {
                            batches_cost += own;
                        }
                        if let Some(signer) = signer {
                            *shares.entry(signer).or_default() += own;
                        }
                    }
                }
            }
        }
        // What nobody might pay for never gets much. Whoever sent more than its share gets the rest.
        let share = limit / DOUBTFUL_SHARE;
        let (mut doubtful_cost, mut has_others) = (0, false);
        doubtful.sort_by_key(|(rank, _)| *rank);
        let doubtful = doubtful.into_iter().map(|(_, rest)| (rest, true));
        let doubtful = place.map(|rest| (rest, true)).into_iter().chain(doubtful);
        let crowded = crowded.into_iter().map(|rest| (rest, false));
        for ((index, transition, own, bill, draws), is_doubtful) in doubtful.chain(crowded) {
            let has_place = kept == Some(index);
            if space.is_over() && !has_place {
                break;
            }
            // One that is larger than the share could never be ordered otherwise. It goes alone, or
            // with the one that has the place.
            let own = own.room(&costs);
            let is_in_share = doubtful_cost + own <= share || own > share && !has_others;
            let is_drawn = draws == 0 || draw_work + draws <= draw_limit;
            let is_too_much = cost > 0 && cost + own > limit;
            if !is_drawn || is_too_much || is_doubtful && !is_in_share {
                continue;
            }
            match judge(&mut ledger, &transition, bill.as_deref())? {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) if !is_doubtful => {}
                Verdict::Funded(booking) | Verdict::Doubtful(booking) => {
                    if has_place || space.take(index) {
                        ledger.enter(booking);
                        cost += own;
                        draw_work += draws;
                        if is_doubtful {
                            doubtful_cost += own;
                            has_others |= !has_place;
                        }
                        choices[index] = OrderChoice::Taken;
                    }
                }
            }
        }
        let chain_lock = core_rpc.get_best_chain_lock().ok();
        Ok(OrderPick {
            choices,
            chain_lock: chain_lock.filter(|lock| lock.block_height > draft.core_height),
        })
    }

    /// Takes the first one of those that take long, if somebody pays for it for sure. Gives its place,
    /// how much of the room it needs, and the work of its draws. What can never go is refused.
    /// Whoever pays for one that was ordered waits behind the others with the next one, which is for
    /// the mempool to see to.
    #[allow(clippy::too_many_arguments)]
    fn long_one(
        &self,
        draft: &OrderDraft<'_>,
        tries: &BTreeMap<&[u8], usize>,
        ledger: &mut Ledger<'_>,
        space: &mut dyn OrderSpace,
        choices: &mut [OrderChoice],
        draw_limit: u32,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(usize, u64, u32)>, Error> {
        let costs = costs(platform_version)?;
        let waiting = draft.waiting.iter().enumerate();
        for (index, waiting) in waiting.filter(|(_, one)| one.is_long) {
            if space.is_over() || space.is_quarter_over() {
                break;
            }
            if tries.contains_key(waiting.transaction) {
                continue;
            }
            let bill = self.bills.get(&hash_single(waiting.transaction));
            let is_other_turn = !draft.height.is_multiple_of(MANY_TREES_TURNS);
            if is_other_turn && bill.as_ref().is_some_and(|bill| bill.has_many_trees) {
                continue;
            }
            let transition = decode(waiting.transaction, Some(waiting.witness), platform_version)
                .filter(|one| self.is_sound(one, platform_version));
            let Some(transition) = transition else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            let size = waiting.transaction.len() + waiting.witness.len();
            let own = self.run_cost_v0(&transition, size, platform_version);
            let runs = |own: &RunCost| {
                !own.is_too_long(&costs)
                    && !own.has_too_many_trees(platform_version)
                    && !own.has_too_much_weight(platform_version)
            };
            let Some(own) = tolerate(own)?.filter(runs) else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            if is_other_turn && own.has_many_trees(platform_version) {
                continue;
            }
            let draws = self.draw_work_of(&transition, platform_version)?;
            if draws > draw_limit {
                continue;
            }
            let booking = match judge(ledger, &transition, bill.as_deref())? {
                Verdict::Funded(booking) => booking,
                Verdict::Refused => {
                    choices[index] = OrderChoice::Refused;
                    continue;
                }
                Verdict::Doubtful(_) => continue,
            };
            if space.take(index) {
                ledger.enter(booking);
                return Ok(Some((index, own.room(&costs), draws)));
            }
        }
        Ok(None)
    }

    pub(super) fn length_v0(
        &self,
        raw: &RawStateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<Length, Error> {
        let costs = costs(platform_version)?;
        let witness = raw.witness.as_deref();
        let Some(transition) = decode(&raw.transaction, witness, platform_version) else {
            return Ok(Length::Usual);
        };
        let size = raw.transaction.len() + witness.map_or(0, <[u8]>::len);
        let own = self.run_cost_v0(&transition, size, platform_version)?;
        Ok(if own.is_too_long(&costs) {
            Length::TooLong {
                cost_us: own.in_its_own_block(),
                longest_us: costs.longest.into(),
            }
        } else if own.has_too_many_trees(platform_version) {
            Length::TooManyTrees {
                trees: own.trees,
                most: most_trees(platform_version),
            }
        } else if own.has_too_much_weight(platform_version) {
            Length::TooMuchWeight {
                weight: own.weight,
                most: most_weight(platform_version),
            }
        } else if own.is_long(&costs) {
            Length::Long {
                cost_us: own.with_later_blocks(),
                usual_us: usual_limit(&costs),
                has_many_trees: own.has_many_trees(platform_version),
            }
        } else {
            Length::Usual
        })
    }

    /// Takes the place for a transition that nobody might pay for: the one that waited longest, or one
    /// of somebody with whom nothing went wrong lately.
    fn kept_place(
        &self,
        draft: &OrderDraft<'_>,
        tries: &BTreeMap<&[u8], usize>,
        ledger: &mut Ledger<'_>,
        space: &mut dyn OrderSpace,
        choices: &mut [OrderChoice],
        platform_version: &PlatformVersion,
    ) -> Result<Option<Offer>, Error> {
        // After a block that could not run, orders are short, and somebody has to pay for them.
        if space.count_left() < DOUBTFUL_SHARE as usize {
            return Ok(None);
        }
        let waiting = draft.waiting.iter().enumerate();
        let mut blamed = None;
        for (index, waiting) in waiting.filter(|(_, one)| one.may_have_place) {
            if tries.contains_key(waiting.transaction) {
                continue;
            }
            // The rest of the time is for those who pay.
            if space.is_over() || space.is_quarter_over() {
                break;
            }
            let transition = decode(waiting.transaction, Some(waiting.witness), platform_version);
            let Some(transition) = transition else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            let is_blamed = is_blamed(ledger, &transition)?;
            if is_blamed && blamed.is_some() {
                continue;
            }
            let size = waiting.transaction.len() + waiting.witness.len();
            let own = self.cost_in_place(&transition, size, platform_version)?;
            let Some(own) = own else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            let bill = self.bills.get(&hash_single(waiting.transaction));
            let is_sound = self.is_sound(&transition, platform_version);
            let verdict = judge(ledger, &transition, bill.as_deref())?;
            if !is_sound || matches!(verdict, Verdict::Refused) {
                choices[index] = OrderChoice::Refused;
                continue;
            }
            let offer = (index, transition, own, bill, 0);
            if is_blamed {
                blamed = Some(offer);
            } else if space.take(index) {
                return Ok(Some(offer));
            }
        }
        Ok(blamed.filter(|offer| space.take(offer.0)))
    }

    /// What a transition costs, if it may have the place that each order keeps for one that nobody
    /// might pay for.
    fn cost_in_place(
        &self,
        transition: &StateTransition,
        size: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Option<RunCost>, Error> {
        let costs = costs(platform_version)?;
        let own = self.run_cost_v0(transition, size, platform_version);
        let Some(own) = tolerate(own)? else {
            return Ok(None);
        };
        let is_small = own.with_later_blocks() <= u64::from(costs.limit) / KEPT_SHARE;
        // Draws have a room of their own.
        let fits = is_small && self.draw_work_of(transition, platform_version)? == 0;
        Ok(fits.then_some(own))
    }

    pub(super) fn party_v0(
        &self,
        transaction: &[u8],
        witness: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Party, Error> {
        let bill = self.bills.get(&hash_single(transaction));
        let payer = bill.and_then(|bill| bill.payer());
        let Some(transition) = decode(transaction, Some(witness), platform_version) else {
            return Ok(Party::default());
        };
        let size = transaction.len() + witness.len();
        let cost = self.cost_in_place(&transition, size, platform_version)?;
        Ok(Party {
            payer,
            signer: signer(&transition),
            may_have_place: cost.is_some(),
        })
    }

    pub(super) fn standing_v0(
        &self,
        bill: &Bill,
        platform_version: &PlatformVersion,
    ) -> Result<Standing, Error> {
        if bill.is_tight {
            return Ok(match bill.is_long {
                true => Standing::Refused(None),
                false => Standing::Doubtful,
            });
        }
        for owed in bill.owed.iter().chain(&bill.refusal) {
            let balance = owed.payer.balance(&self.drive, platform_version)?;
            if balance < owed.needs {
                return Ok(match bill.is_long {
                    true => Standing::Refused(Some(Shortage {
                        payer: owed.payer.id(),
                        balance,
                        needs: owed.needs,
                    })),
                    false => Standing::Doubtful,
                });
            }
        }
        Ok(match bill.is_long {
            true => Standing::Long,
            false => Standing::Funded,
        })
    }

    /// How much work the draws may take that a block asks the next one for, when the state is that of
    /// `state_height`. The last block of a quorum can ask for none.
    fn draw_limit(
        &self,
        height: u64,
        state_height: u64,
        platform_version: &PlatformVersion,
    ) -> Result<u32, Error> {
        let limits = &platform_version.system_limits;
        let limit = limits.max_random_draw_work_per_block.unwrap_or_default();
        let schedule = self.drive.fetch_block_schedule(None, platform_version)?;
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            return Ok(0);
        };
        // A block may have been committed since the ledger looked at the state.
        let state_time = self.state.load().last_committed_block_time_ms();
        if state_time.is_some_and(|time| schedule.block_times_ms.last() != Some(&time)) {
            return Ok(0);
        }
        let place = height.checked_sub(state_height).map(|place| place as usize);
        let term = |place: usize| schedule.rules.get(place).map(|rules| rules.term);
        let goes_on = place
            .is_some_and(|place| term(place).is_some_and(|this| term(place + 1) == Some(this)));
        Ok(if goes_on { limit } else { 0 })
    }

    /// How much work the draws take that a transition asks for.
    fn draw_work_of(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<u32, Error> {
        let draws = tolerate(self.random_draws_of(transition, None, platform_version))?;
        Ok(draws.map_or(0, |draws| draws.work))
    }

    /// Whether the rules that need no state let a transition pass.
    fn is_sound(&self, transition: &StateTransition, platform_version: &PlatformVersion) -> bool {
        if !transition.has_basic_structure_validation(platform_version) {
            return true;
        }
        let result = transition.validate_basic_structure(self.config.network, platform_version);
        result.is_ok_and(|result| result.is_valid())
    }
}

/// What a proposer finds about a transition. What is itself at fault is refused.
fn judge(
    ledger: &mut Ledger<'_>,
    transition: &StateTransition,
    bill: Option<&Bill>,
) -> Result<Verdict, Error> {
    let verdict = tolerate(ledger.judge(transition, bill))?;
    Ok(verdict.unwrap_or(Verdict::Refused))
}

/// Whether something went wrong lately with whoever stands behind a transition, or with itself.
fn is_blamed(ledger: &mut Ledger<'_>, transition: &StateTransition) -> Result<bool, Error> {
    let is_blamed = tolerate(ledger.is_blamed(transition))?;
    Ok(is_blamed.unwrap_or(true))
}

/// Gives nothing for what a transition is at fault for, or one of them would end each proposer in
/// turn. A fault of this node stays an error.
fn tolerate<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.is_local_failure() => Err(error),
        Err(error) => {
            tracing::warn!(%error, "a transition cannot be judged for an order");
            Ok(None)
        }
    }
}

pub(super) fn costs(platform_version: &PlatformVersion) -> Result<OrderCosts, Error> {
    let ordering = platform_version.consensus.ordering;
    let ordering = ordering.ok_or(ExecutionError::CorruptedCodeExecution(
        "a version with rules for orders has no parameters for them",
    ))?;
    Ok(ordering.costs)
}

/// The state transition in some bytes. One in the split form can come without its witness.
pub(super) fn decode(
    transaction: &[u8],
    witness: Option<&[u8]>,
    platform_version: &PlatformVersion,
) -> Option<StateTransition> {
    let raw = RawStateTransition {
        transaction: transaction.to_vec(),
        witness: witness.map(<[u8]>::to_vec),
    };
    let raw = match (raw.form(), &raw.witness) {
        (StateTransitionForm::Legacy, Some(witness)) if witness.is_empty() => RawStateTransition {
            witness: None,
            ..raw
        },
        _ => raw,
    };
    match raw.decode(None, platform_version).ok()? {
        DecodedStateTransition::Legacy(transition) => Some(transition),
        DecodedStateTransition::Split(SplitStateTransition::V0(split)) => Some(split.transition),
    }
}
