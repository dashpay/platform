//! The batch transformer's per-document generation 1 (protocol version 16), which a document
//! type's `permissions` change; every other type is transformed by generation 0.

mod asset_actions;
mod document_transition;

pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) use document_transition::BatchTransitionDocumentTransformerV1;
