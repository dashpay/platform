mod cost;
mod ledger;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::{BlockOrder, EarlierOrders, OrderPick};
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use cost::static_cost;
use dpp::dashcore::ChainLock;
use dpp::state_transition::split_form::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, StateTransitionForm,
};
use dpp::state_transition::StateTransition;
use dpp::version::{OrderCosts, PlatformVersion};
use ledger::Ledger;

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
            let witness = order.witnesses.get(index);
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
                transaction.len() + witness.map_or(0, Vec::len),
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
        order: BlockOrder<'_>,
        earlier: EarlierOrders<'_>,
        platform_version: &PlatformVersion,
    ) -> Result<OrderPick, Error> {
        let costs = costs(platform_version)?;
        let known = |transactions: &[Vec<u8>]| -> Vec<StateTransition> {
            let transitions = transactions.iter();
            transitions
                .filter_map(|transaction| decode(transaction, None, platform_version))
                .collect()
        };
        let mut ledger = Ledger::new(&self.drive, platform_version);
        for transition in known(earlier.open) {
            ledger.book(&transition)?;
        }
        for transition in known(earlier.left_out) {
            ledger.blame(&transition)?;
        }
        let mut cost = 0_u64;
        let mut is_taken = Vec::with_capacity(order.transactions.len());
        for (index, transaction) in order.transactions.iter().enumerate() {
            let witness = order.witnesses.get(index);
            let transition = match cost < costs.limit.into() {
                true => decode(transaction, witness, platform_version),
                false => None,
            };
            let Some(transition) = transition.filter(|one| self.is_sound(one, platform_version))
            else {
                is_taken.push(false);
                continue;
            };
            let size = transaction.len() + witness.map_or(0, Vec::len);
            let own = static_cost(&transition, size, &costs);
            let fits = cost == 0 || cost + own <= costs.limit.into();
            let is_good = fits && ledger.admit(&transition)?;
            cost += if is_good { own } else { 0 };
            is_taken.push(is_good);
        }
        let chain_lock = core_rpc.get_best_chain_lock().ok();
        Ok(OrderPick {
            is_taken,
            chain_lock: chain_lock.filter(|lock| lock.block_height > order.core_height),
        })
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
    witness: Option<&Vec<u8>>,
    platform_version: &PlatformVersion,
) -> Option<StateTransition> {
    let raw = RawStateTransition {
        transaction: transaction.to_vec(),
        witness: witness.cloned(),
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
