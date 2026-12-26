mod cost;
mod ledger;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::{
    BlockOrder, OrderChoice, OrderDraft, OrderPick, OrderSpace, WaitingTransaction,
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
use dpp::version::{OrderCosts, PlatformVersion};
use ledger::{Ledger, Verdict, Weight};
use std::collections::BTreeMap;

/// The part of what an order may cost, one of so many, that goes to transitions which nobody might
/// pay for. A proposer who takes no more keeps an eighth of a block's time at stake.
const DOUBTFUL_SHARE: u64 = 8;

/// The part of an order, one of so many, that one signer gets while others wait. Nobody can tell for
/// sure that somebody pays for a transition, so nobody may fill an order alone.
const SIGNER_SHARE: u64 = 8;

/// A transition that was left out so often lately waits before it is ordered again. Before that it
/// is doubtful, and no more: a dishonest proposer can order anybody's transition with a wrong
/// witness.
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
        for transaction in draft.earlier.left_out.iter().rev().take(MOST_BLAMED) {
            let weight = Weight {
                bytes: transaction.len(),
                estimate: 0,
            };
            if let Some(transition) = decode(transaction, None, platform_version) {
                tolerate(ledger.blame(&transition, weight))?;
            }
        }
        for open in draft.earlier.open {
            let weight = Weight {
                bytes: open.transaction.len(),
                estimate: open.estimate,
            };
            if let Some(transition) = decode(&open.transaction, None, platform_version) {
                tolerate(ledger.book(&transition, weight))?;
            }
        }

        let mut tries: BTreeMap<&[u8], usize> = BTreeMap::new();
        for transaction in draft.earlier.left_out {
            *tries.entry(transaction).or_default() += 1;
        }

        let mut choices = vec![OrderChoice::Later; draft.waiting.len()];
        let mut cost = 0_u64;
        let mut shares: BTreeMap<_, u64> = BTreeMap::new();
        let (mut crowded, mut doubtful) = (Vec::new(), Vec::new());
        for (index, waiting) in draft.waiting.iter().enumerate() {
            if cost >= limit || space.is_over() {
                break;
            }
            let tries = tries.get(waiting.transaction).copied().unwrap_or_default();
            let transition = decode(waiting.transaction, Some(waiting.witness), platform_version);
            let transition = transition.filter(|_| tries < MOST_TRIES);
            let Some(transition) = transition.filter(|one| self.is_sound(one, platform_version))
            else {
                choices[index] = OrderChoice::Refused;
                continue;
            };
            let size = waiting.transaction.len() + waiting.witness.len();
            let own = static_cost(&transition, size, &costs);
            if tries > 0 {
                doubtful.push((index, transition, own));
                continue;
            }
            // Anybody can top up an identity, which counts for nobody.
            let signer = transition.signature_public_key_id();
            let signer = signer.and_then(|_| transition.owner_id());
            let share = signer.and_then(|signer| shares.get(&signer).copied());
            if share.is_some_and(|share| share + own > limit / SIGNER_SHARE) {
                crowded.push((index, transition, own));
                continue;
            }
            let verdict = tolerate(ledger.judge(&transition, waiting.weight()))?;
            match verdict.unwrap_or(Verdict::Refused) {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) => doubtful.push((index, transition, own)),
                Verdict::Funded(booking) => {
                    if (cost == 0 || cost + own <= limit) && space.take(index) {
                        ledger.enter(booking);
                        cost += own;
                        choices[index] = OrderChoice::Taken;
                        if let Some(signer) = signer {
                            *shares.entry(signer).or_default() += own;
                        }
                    }
                }
            }
        }
        // Whoever sent more than its share gets what the others leave. What nobody might pay for
        // comes last, and never gets much.
        let mut doubtful_cost = 0;
        let crowded = crowded.into_iter().map(|rest| (rest, false));
        let doubtful = doubtful.into_iter().map(|rest| (rest, true));
        for ((index, transition, own), is_doubtful) in crowded.chain(doubtful) {
            if space.is_over() {
                break;
            }
            let is_in_share = doubtful_cost == 0 || doubtful_cost + own <= limit / DOUBTFUL_SHARE;
            if is_doubtful && !is_in_share || cost > 0 && cost + own > limit {
                continue;
            }
            let weight = draft.waiting[index].weight();
            let verdict = tolerate(ledger.judge(&transition, weight))?;
            match verdict.unwrap_or(Verdict::Refused) {
                Verdict::Refused => choices[index] = OrderChoice::Refused,
                Verdict::Doubtful(_) if !is_doubtful => {}
                Verdict::Funded(booking) | Verdict::Doubtful(booking) => {
                    if space.take(index) {
                        ledger.enter(booking);
                        cost += own;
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

    pub(super) fn is_unfunded_v0(
        &self,
        transaction: &[u8],
        witness: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let Some(transition) = decode(transaction, Some(witness), platform_version) else {
            return Ok(false);
        };
        let height = self.state.load().last_committed_block_height();
        let mut ledger = Ledger::new(&self.drive, height, 0, platform_version);
        let weight = Weight {
            bytes: transaction.len(),
            estimate: 0,
        };
        let verdict = ledger.judge(&transition, weight)?;
        Ok(matches!(verdict, Verdict::Doubtful(_)))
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

impl WaitingTransaction<'_> {
    fn weight(&self) -> Weight {
        Weight {
            bytes: self.transaction.len(),
            estimate: self.estimate,
        }
    }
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
