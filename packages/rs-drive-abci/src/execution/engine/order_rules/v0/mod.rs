mod cost;
mod ledger;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::bill::Bill;
use crate::execution::engine::order_rules::{
    BlockOrder, OrderChoice, OrderDraft, OrderPick, OrderSpace, Standing,
};
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use cost::static_cost;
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

/// The part of what an order may cost, one of so many, that goes to transitions which nobody might
/// pay for. A proposer who takes no more keeps an eighth of a block's time at stake.
const DOUBTFUL_SHARE: u64 = 8;

/// The part of an order, one of so many, that one signer gets while others wait. Nobody can tell for
/// sure that somebody pays for a transition, so nobody may fill an order alone.
const SIGNER_SHARE: u64 = 8;

/// A transition that was left out so often lately waits before it is ordered again.
const MOST_TRIES: usize = 2;

/// How many of the transitions that were left out a proposer looks at, the last ones first. Somebody
/// else may have made them many, and the time for an order is short.
const MOST_BLAMED: usize = 256;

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
            // Room for draws can be missing, which is nobody's fault.
            if self.draw_work_of(&transition, platform_version)? == 0 {
                tolerate(ledger.blame(&transition))?;
            }
        }
        for transaction in draft.earlier.open {
            let bill = self.bills.get(&hash_single(transaction));
            // The bills go when a block has run, and the state tells from then on what is left.
            let last_run = self.committed_block_height_guard.load(Ordering::Relaxed);
            let has_run = last_run.saturating_add(1) >= draft.height;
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
        let mut shares: BTreeMap<_, u64> = BTreeMap::new();
        let (mut crowded, mut doubtful) = (Vec::new(), Vec::new());
        // It costs nothing to send more of these, so everybody takes turns: signers, and among those
        // the sponsors that they name. What nobody signed has one turn together.
        let mut doubted: BTreeMap<_, usize> = BTreeMap::new();
        let mut rank = |transition: &StateTransition, bill: Option<&Bill>| {
            let mut count = |payer| {
                let count = doubted.entry(payer).or_default();
                *count += 1;
                *count
            };
            let signer = signer(transition);
            let sponsor = bill.and_then(Bill::sponsor);
            (
                count((signer, None)),
                sponsor.map_or(1, |sponsor| count((None, Some(sponsor)))),
            )
        };
        for (index, waiting) in draft.waiting.iter().enumerate() {
            // Whatever nobody might pay for needs its time too.
            let is_late = !doubtful.is_empty() && space.is_late();
            if cost >= limit || is_late || space.is_over() {
                break;
            }
            let tries = tries.get(waiting.transaction).copied().unwrap_or_default();
            let transition = decode(waiting.transaction, Some(waiting.witness), platform_version);
            let Some(transition) = transition.filter(|one| self.is_sound(one, platform_version))
            else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            // The block would leave out what the next one has no room to draw.
            let draws = self.draw_work_of(&transition, platform_version)?;
            // One with draws may have been left out for want of room, which is nobody's fault.
            if tries >= MOST_TRIES && draws == 0 {
                choices[index] = OrderChoice::Refused;
                continue;
            }
            if draws > 0 && draw_work + draws > draw_limit {
                continue;
            }
            let size = waiting.transaction.len() + waiting.witness.len();
            let own = static_cost(&transition, size, &costs);
            let bill = self.bills.get(&hash_single(waiting.transaction));
            // Nobody knows whether the room was missing or somebody who pays.
            if tries > 0 && draws > 0 {
                let rank = rank(&transition, bill.as_deref());
                doubtful.push((rank, (index, transition, own, bill, draws)));
                continue;
            }
            let signer = signer(&transition);
            let share = signer.and_then(|signer| shares.get(&signer).copied());
            if share.is_some_and(|share| share + own > limit / SIGNER_SHARE) {
                crowded.push((index, transition, own, bill, draws));
                continue;
            }
            match judge(&mut ledger, &transition, bill.as_deref())? {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) => {
                    let rank = rank(&transition, bill.as_deref());
                    doubtful.push((rank, (index, transition, own, bill, draws)));
                }
                Verdict::Funded(booking) => {
                    if (cost == 0 || cost + own <= limit) && space.take(index) {
                        ledger.enter(booking);
                        cost += own;
                        draw_work += draws;
                        choices[index] = OrderChoice::Taken;
                        if let Some(signer) = signer {
                            *shares.entry(signer).or_default() += own;
                        }
                    }
                }
            }
        }
        // What nobody might pay for never gets much. Whoever sent more than its share gets the rest.
        let mut doubtful_cost = 0;
        doubtful.sort_by_key(|(rank, _)| *rank);
        let doubtful = doubtful.into_iter().map(|(_, rest)| (rest, true));
        let crowded = crowded.into_iter().map(|rest| (rest, false));
        for ((index, transition, own, bill, draws), is_doubtful) in doubtful.chain(crowded) {
            if space.is_over() {
                break;
            }
            let is_in_share = doubtful_cost == 0 || doubtful_cost + own <= limit / DOUBTFUL_SHARE;
            let is_drawn = draws == 0 || draw_work + draws <= draw_limit;
            let is_too_much = cost > 0 && cost + own > limit;
            if !is_drawn || is_too_much || is_doubtful && !is_in_share {
                continue;
            }
            match judge(&mut ledger, &transition, bill.as_deref())? {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) if !is_doubtful => {}
                Verdict::Funded(booking) | Verdict::Doubtful(booking) => {
                    if space.take(index) {
                        ledger.enter(booking);
                        cost += own;
                        draw_work += draws;
                        doubtful_cost += if is_doubtful { own } else { 0 };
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

    pub(super) fn standing_v0(
        &self,
        bill: &Bill,
        platform_version: &PlatformVersion,
    ) -> Result<Standing, Error> {
        if bill.is_tight {
            return Ok(Standing::Doubtful);
        }
        for owed in bill.owed.iter().chain(&bill.refusal) {
            if owed.payer.balance(&self.drive, platform_version)? < owed.needs {
                return Ok(Standing::Doubtful);
            }
        }
        Ok(Standing::Funded)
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

fn costs(platform_version: &PlatformVersion) -> Result<OrderCosts, Error> {
    let ordering = platform_version.consensus.ordering;
    let ordering = ordering.ok_or(ExecutionError::CorruptedCodeExecution(
        "a version with rules for orders has no parameters for them",
    ))?;
    Ok(ordering.costs)
}

/// The state transition in some bytes. One in the split form can come without its witness.
fn decode(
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
