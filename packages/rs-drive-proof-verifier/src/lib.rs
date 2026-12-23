//! Proof verification library for Dash Drive
#![warn(missing_docs)]
#![allow(clippy::result_large_err)]

pub mod block_proof;
/// Errors that can occur during proof verification
pub mod error;
/// Implementation of proof verification
mod proof;
pub mod types;
mod verify;
pub use error::Error;
/// The path and key Platform stores one asset lock outpoint under, for a client that builds
/// the request the proof is then verified against.
pub use proof::asset_lock_outpoint_info::asset_lock_outpoint_keys_in_path;
pub use proof::chained_document::{
    verify_chained_documents_proof as verify_chained_documents_tenderdash_proof, ChainedDocuments,
};
pub use proof::composite_document::{
    verify_composite_documents_proof as verify_composite_documents_tenderdash_proof,
    CompositeDocuments,
};
/// The wire form of the keys an identity request selects, for a client that builds the
/// request the proof is then verified against.
pub use proof::identity_with_keys::key_selection_to_request;
// Re-export the per-sub-query result of a composite query at the
// crate root, paralleling `SplitCountEntry` below, so SDK consumers can
// name it without depending on rs-drive directly.
pub use drive::query::SubQueryResult as CompositeSubQueryResult;
pub use proof::document_count::{
    verify_aggregate_count_proof, verify_carrier_aggregate_count_proof,
    verify_distinct_count_proof, verify_point_lookup_count_proof,
    verify_primary_key_count_tree_proof, DocumentCount,
};
/// Verified having-range (`GROUP BY … HAVING <aggregate> <op> <value>
/// LIMIT n`) result types. `DocumentHavingEntries` carries one entry
/// per matching group **in axis order**;
/// [`verify_having_range_proof`] is the tenderdash-composition wrapper
/// that binds the proof's reconstructed root hash to the signed app
/// hash and returns the verified entry list — including its
/// completeness: an in-range group the node omitted fails verification.
pub use proof::document_having::{verify_having_range_proof, DocumentHavingEntries};
/// Verified ranked (`GROUP BY … ORDER BY <aggregate> LIMIT n
/// [OFFSET m]`) result types. `DocumentRankedEntries` carries one entry
/// per returned group **in ranking order**, plus the `starting_rank`
/// that pins each entry to an absolute position;
/// [`verify_ranked_top_k_proof`] is the tenderdash-composition wrapper
/// that binds the proof's reconstructed root hash to the signed app
/// hash and returns the whole verified [`drive::query::RankedPage`].
pub use proof::document_ranked::{verify_ranked_top_k_proof, DocumentRankedEntries};
pub use proof::document_split_count::DocumentSplitCounts;
// Re-export `SplitCountEntry` from rs-drive at the proof-verifier
// crate root so SDK consumers don't have to depend on rs-drive
// directly just to name the entry type returned by
// `verify_distinct_count_proof` and `DocumentSplitCounts::from_verified`.
pub use drive::query::SplitCountEntry;
// Same treatment for the ranked surface's entry types, plus the
// fixed-point scale the Avg axis sorts by. `RANKED_AVG_SCALE` is
// itself a re-export of grovedb's `AVG_FIXED_POINT_SCALE` — it moved
// from 10^15 to 10^19 late in grovedb's development, so clients must
// read it from here and never hardcode the literal. Divide an
// `AvgFixedPoint` value by it (or call `RankedEntryValue::as_f64`) to
// render an average.
//
// The fixed point is the exact integer grovedb ranks on **when it came
// from a proof**. `DocumentRankedEntries::from_unproved_response`
// reconstructs it from the wire's `double` (the no-proof path carries
// an f64 approximation, since a proof-verifying client rebuilds the
// entry from the proof instead), so on that path the low digits past
// f64's ~15–16 significant decimals are noise. Anything that needs the
// committed integer must go through the proof.
// `RankedPage` rides along because it is what
// `verify_ranked_top_k_proof` returns: a caller verifying a ranked
// proof for themselves needs to name the type without depending on
// rs-drive.
pub use drive::query::{RankedEntry, RankedEntryValue, RankedPage, RANKED_AVG_SCALE};
/// Verified average result types. Average-side analog of `DocumentSum`
/// / `DocumentSplitSums`; carry the `(count, sum)` pair the verifier
/// recovers from grovedb PR 670's `AggregateCountAndSumOnRange`
/// primitive. Client computes `avg = sum / count`.
pub use proof::document_average::{
    average_to_decimal_string, verify_aggregate_count_and_sum_proof,
    verify_carrier_aggregate_count_and_sum_proof, verify_distinct_count_and_sum_proof,
    verify_point_lookup_count_and_sum_proof, verify_primary_key_count_sum_tree_proof,
    DocumentAverage,
};
pub use proof::document_split_average::{DocumentSplitAverages, SplitAverageEntry};
/// Verified sum result types. Sum-side analogs of `DocumentCount` /
/// `DocumentSplitCounts`; see their respective module docs for the
/// grovedb PR 670 dependency status.
pub use proof::document_split_sum::{DocumentSplitSums, SplitSumEntry};
pub use proof::document_sum::{
    verify_aggregate_sum_proof, verify_carrier_aggregate_sum_proof, verify_distinct_sum_proof,
    verify_point_lookup_sum_proof, verify_primary_key_sum_tree_proof, DocumentSum,
};
// Re-export the rs-drive `SumEntry` + `AverageEntry` at the
// proof-verifier crate root, paralleling `SplitCountEntry` above —
// the per-shape verifier helpers above all return these types.
pub use drive::query::drive_document_average_query::AverageEntry;
pub use drive::query::SumEntry;
pub use proof::state_before_block::{
    verify_state_transition_result_around_block,
    verify_state_transition_result_around_verified_inclusion, StateBeforeBlock,
    StateBeforeBlockVerification, StateTransitionResultAroundBlock,
};
pub use proof::wait_receipt::{
    verify_wait_inclusion, verify_wait_transaction_receipt, VerifiedTransactionReceipt,
};
pub use proof::{FromProof, Length};

use dpp::state_transition::StateTransition;
use drive::drive::Drive;

/// Whether `state_transition` has the wire shape that may produce Drive's
/// merged multi-item batch proof layout (a V1 batch carrying at least two items).
///
/// Delegates to [`Drive::state_transition_may_have_merged_proof`] so callers
/// such as DAPI share Drive's single predicate without depending on `drive`
/// directly.
pub fn state_transition_may_have_merged_proof(state_transition: &StateTransition) -> bool {
    Drive::state_transition_may_have_merged_proof(state_transition)
}

// Re-export context provider types from dash-context-provider
#[cfg(feature = "mocks")]
pub use dash_context_provider::MockContextProvider;
pub use dash_context_provider::{
    ContextProvider, ContextProviderError, DataContractProvider, QuorumKeyFuture,
};

/// From Request
pub mod from_request;
/// Implementation of unproved verification
pub mod unproved;

// Needed for #[derive(PlatformSerialize, PlatformDeserializeTrusted, PlatformDeserializeUntrusted)]
#[cfg(feature = "mocks")]
use dpp::serialization;
