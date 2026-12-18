use dpp::consensus::ConsensusError;
/// transformer
pub mod transformer;

use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionAction;

#[derive(Debug, Clone)]
/// document delete transition action v0
pub struct DocumentDeleteTransitionActionV0 {
    /// base
    pub base: DocumentBaseTransitionAction,
    /// The bar (a ban or a live suspension) contract moderation let this action through
    /// under, on a document type with permissions: the action then goes on only for the
    /// document's owner. `None` when no bar applies.
    pub bar: Option<ConsensusError>,
}

/// document delete transition action accessors v0
pub trait DocumentDeleteTransitionActionAccessorsV0 {
    /// base
    fn base(&self) -> &DocumentBaseTransitionAction;
    /// base owned
    fn base_owned(self) -> DocumentBaseTransitionAction;
    /// The bar contract moderation let the action through under, on a document type with
    /// permissions; `None` when no bar applies
    fn bar(&self) -> Option<&ConsensusError>;
    /// Records the bar contract moderation let the action through under
    fn set_bar(&mut self, bar: ConsensusError);
}
