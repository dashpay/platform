use dpp::platform_value::BinaryData;
use dpp::state_transition::StateTransition;

/// A state transition as the execution step reads it: without the bytes that only authorize
/// it.
///
/// It holds no signature of an identity-signed transition and no signature made with the key
/// of an asset lock: those are verified by the authorization step, which execution asks once it
/// has read the key. Everything else the transition carries is here, including the id of the
/// signing key, which names the key execution reads and charges for. The address witnesses and
/// the proofs of possession of added keys are here too, for the execution checks that verify
/// them, and so are the asset lock signature of a shield from asset lock and every shielded
/// bundle, which execution verifies in the transforms that read them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExecutionInput {
    state_transition: StateTransition,
}

impl ExecutionInput {
    /// The execution input of a transition in the legacy form, which carries its witness: a
    /// copy of it whose signature is emptied, except for a shield from asset lock.
    pub(crate) fn from_legacy_form(state_transition: &StateTransition) -> Self {
        let mut state_transition = state_transition.clone();
        if !matches!(state_transition, StateTransition::ShieldFromAssetLock(_)) {
            // `false` for a kind that carries no signature of its own, which leaves it as it is.
            state_transition.set_signature(BinaryData::default());
        }
        ExecutionInput { state_transition }
    }

    /// The transition without its authorizing bytes, which every execution check reads.
    pub(crate) fn state_transition(&self) -> &StateTransition {
        &self.state_transition
    }
}
