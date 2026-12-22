//! The permission decision as consensus runs it: the reads a document type's `permissions`
//! make of state, billed to the transition ([`DocumentPermissionResolver`]), and the decision
//! on one document action with its refusal ([`judge_document_action`]), put together for a
//! transfer, a price update and a purchase by [`judge_asset_action`], and its read-free part,
//! run where the action is built ([`refusal_before_reads`]).

mod asset_action;
mod contract_role;
mod judge;
pub(crate) mod permission_reservation;
mod refusal_before_reads;
mod resolver;

pub(crate) use asset_action::judge_asset_action;
pub(in crate::execution) use contract_role::holds_contract_role;
pub(crate) use judge::judge_document_action;
pub(crate) use refusal_before_reads::{not_permitted, refusal_before_reads};
pub(crate) use resolver::{ActedOnVersions, DocumentPermissionResolver};
