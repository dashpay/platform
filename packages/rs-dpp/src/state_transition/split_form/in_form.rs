use super::types::StateTransitionForm;
use crate::state_transition::StateTransition;

/// A state transition with the form its signatures were made for.
///
/// The transition does not show that form. One joined with signatures that travelled beside it
/// serializes like one that carries them inside, to bytes nobody sent, whose hash is an id no
/// node knows. Whoever takes a transition out of a
/// [`RawStateTransition`](super::RawStateTransition) knows its [`form`](super::RawStateTransition::form)
/// and keeps it with this type.
#[derive(Debug, Clone, PartialEq)]
pub struct StateTransitionInForm {
    transition: StateTransition,
    form: StateTransitionForm,
}

impl StateTransitionInForm {
    /// `transition` as it was read from, or signed for, a transaction of this `form`. One that is
    /// not signed yet is in the legacy form until it is signed for the other.
    pub fn new(transition: StateTransition, form: StateTransitionForm) -> Self {
        Self { transition, form }
    }

    /// The form the signatures were made for.
    pub fn form(&self) -> StateTransitionForm {
        self.form
    }

    /// The transition to read. To send it, or to take its
    /// [`transaction_id`](StateTransition::transaction_id), use [`Self::signed_inside`].
    pub fn transition(&self) -> &StateTransition {
        &self.transition
    }

    /// The transition, its form forgotten.
    pub fn into_transition(self) -> StateTransition {
        self.transition
    }

    /// The transition when its own bytes are the ones that are sent and their hash is its id.
    /// `None` when its signatures travel beside it: the
    /// [`RawStateTransition`](super::RawStateTransition) has both then.
    pub fn signed_inside(&self) -> Option<&StateTransition> {
        match self.form {
            StateTransitionForm::Legacy => Some(&self.transition),
            StateTransitionForm::Split => None,
        }
    }

    /// Change the transition, for example sign it again. A signature that `change` replaces is
    /// one made for the transition's own bytes, so the transition is in the legacy form from then
    /// on. Anything else leaves the form: a refused signature, the same one written back, or a
    /// change of another field. For a transition signed again for the split form, use
    /// [`Self::new`].
    pub fn update<T>(&mut self, change: impl FnOnce(&mut StateTransition) -> T) -> T {
        let before = self.transition.signature().cloned();
        let result = change(&mut self.transition);
        if self.transition.signature() != before.as_ref() {
            self.form = StateTransitionForm::Legacy;
        }
        result
    }
}
