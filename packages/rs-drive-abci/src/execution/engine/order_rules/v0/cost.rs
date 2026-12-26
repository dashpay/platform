use crate::execution::validation::state_transition::authorization::shielded_bundle_sizes;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::OrderCosts;

/// The longest that a transition of `size` bytes, with its witness, can take to run, in
/// microseconds. It follows from what the transition says, so that every voter finds the same.
pub(super) fn static_cost(transition: &StateTransition, size: usize, costs: &OrderCosts) -> u64 {
    let part = |count: usize, cost: u32| count as u64 * u64::from(cost);
    let own = match transition {
        StateTransition::Batch(batch) => part(batch.transitions_len(), costs.batch_member),
        StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_) => {
            costs.contract.into()
        }
        _ => 0,
    };
    let bundles = shielded_bundle_sizes(transition);
    u64::from(costs.transition)
        + part(size.div_ceil(1024), costs.kilobyte)
        + own
        + part(bundles.len(), costs.bundle)
        + part(bundles.iter().sum(), costs.bundle_action)
}
