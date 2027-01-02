//! Top-level dispatcher for the ranked
//! (`ORDER BY <aggregate> LIMIT n OFFSET m`) request.
//!
//! Owns the pipeline: validate → resolve the ranking → pick the covering
//! index → execute → wrap. The drive-abci handler builds a
//! [`DocumentRankedRequest`] and calls
//! [`Drive::execute_document_ranked_request`]; everything past contract
//! lookup lives here.
//!
//! Both [`DocumentRankedRequest`] and [`DocumentRankedResponse`] are the
//! ABI for this dispatcher — public so drive-abci can name the
//! input/output types without reaching into the executor surface.
//!
//! Module is gated `feature = "server"` via the parent's
//! `pub mod drive_dispatcher;` declaration.

use super::mode_detection::detect_ranked_mode;
use super::{RankedPage, RankedPaginationInputs};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::having::HavingClause;
use crate::query::projection::SelectProjection;
use crate::query::ResolvedTimeRange;
use crate::query::{
    key_array_element_clauses, refuse_several_window_selections, OrderClause, WhereClause,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// All inputs required by [`Drive::execute_document_ranked_request`].
/// Built by the gRPC handler from a `GetDocumentsRequestV1` after
/// wire-decoding + contract lookup.
///
/// The list-shaped inputs are borrowed slices rather than owned `Vec`s
/// because the dispatcher only ever reads them — nothing here is
/// canonicalized or rewritten the way count's where-clauses are, so
/// taking ownership would just force the handler into a clone.
///
/// `having` and `start_at` are carried even though a ranked request
/// must leave both empty: drive owns the rejection, so the contract is
/// enforced identically no matter which upstream path built the
/// request. See [`super::mode_detection::detect_ranked_mode_v0`] for
/// why each is refused rather than ignored.
pub struct DocumentRankedRequest<'a> {
    /// Live contract (already loaded by the handler).
    pub contract: &'a DataContract,
    /// Resolved document type within `contract`.
    pub document_type: DocumentTypeRef<'a>,
    /// The single `GROUP BY` property. Must be the covering ranked
    /// index's trailing property.
    pub group_by: &'a [String],
    /// The projection being ranked: `COUNT(*)`, `SUM(field)` or
    /// `AVG(field)`.
    pub select: SelectProjection,
    /// The `HAVING` clauses. Must be empty — boolean per-group
    /// predicates cannot yet be combined with an aggregate ordering.
    pub having: &'a [HavingClause],
    /// The `ORDER BY` clauses. Exactly one, naming the selected
    /// aggregate (`$count` for `COUNT(*)`, otherwise the select's
    /// field); its direction is the ranking direction.
    pub order_by: &'a [OrderClause],
    /// Structured `where` clauses. Empty for the single-property form;
    /// pins on the covering compound index's leading properties for
    /// the pinned-prefix form: one equality pin per property, of which
    /// at most one may instead be a bounded `IN` (one branch per
    /// element, merged; entries then carry `in_key`).
    pub where_clauses: &'a [WhereClause],
    /// The provenance of any `where_clauses` equality produced by
    /// `IN_TIME_RANGE` resolution (see
    /// [`crate::query::DriveDocumentQuery::resolved_time_ranges`]). At most
    /// one, and its resolved bucket-start equality must appear among
    /// `where_clauses` as the pin on the covering index's bucketed first
    /// property. Index selection consumes it through
    /// [`crate::query::index_admissible_for_resolved_time_range`]: a
    /// resolved request is served only by the index bucketing that field
    /// with exactly that grid, and a raw request never by a bucketed
    /// index. Ranked levels sit strictly BELOW the bucketed one (contract
    /// validation guarantees it), so the walk reads the pinned window's
    /// own per-prefix secondary — one window, each document once,
    /// regardless of grid overlap.
    pub resolved_time_ranges: &'a [ResolvedTimeRange],
    /// Request `limit` — the ranking's `k`. **Required**; there is no
    /// server default a verifying client could reproduce.
    pub limit: Option<u32>,
    /// Request `offset` — the rank the page starts at. Optional
    /// (`None` ⇒ 0), unbounded above.
    pub offset: Option<u32>,
    /// Whether the request carried a `start_at` / `start_after` cursor.
    /// Must be `false`.
    pub has_start_at: bool,
    /// Whether to produce a proof instead of materializing entries.
    pub prove: bool,
}

/// Output shape of [`Drive::execute_document_ranked_request`].
///
/// - `Entries(RankedPage)` — the page's entries **in ranking order**
///   plus the rank it starts at; the abci handler maps this straight
///   onto the wire without re-sorting.
/// - `Proof(Vec<u8>)` — grovedb indexed-axis paginated proof bytes the
///   client verifies with
///   [`DriveDocumentRankedQuery::verify_ranked_top_k_proof`](crate::query::DriveDocumentRankedQuery::verify_ranked_top_k_proof),
///   which recovers the same [`RankedPage`].
///
/// There is deliberately no `Aggregate` variant: even `LIMIT 1` returns
/// a one-element entry list, because the caller needs the *group* as
/// much as the value ("which restaurant is best", not just "what the
/// best score is").
#[derive(Debug, Clone)]
pub enum DocumentRankedResponse {
    /// One page of ranked groups, best-first for `DESC` and worst-first
    /// for `ASC`, with the rank the page starts at.
    Entries(RankedPage),
    /// Grovedb indexed-axis paginated top-k proof bytes.
    Proof(Vec<u8>),
}

impl Drive {
    /// Single entry point for a ranked document request.
    ///
    /// 1. [`detect_ranked_mode`] validates the request shape and resolves
    ///    `(axis, descending, k, offset, group property, aggregate
    ///    field)`.
    /// 2. The matching executor picks the covering ranked index and runs
    ///    the read or the proof.
    /// 3. The result is wrapped in [`DocumentRankedResponse`].
    ///
    /// Errors:
    /// - Request-shape failures (wrong `group_by` arity, an `order_by`
    ///   that does not name the `select`'s aggregate, a missing or
    ///   out-of-range `limit`, a malformed `where` pin, a `having`) come back
    ///   as `Error::Query(QuerySyntaxError::*)` —
    ///   see [`super::mode_detection::detect_ranked_mode_v0`] for the
    ///   full grammar.
    /// - "No index declares this ranking axis" comes back as
    ///   `Error::Query(QuerySyntaxError::WhereClauseOnNonIndexedProperty)`
    ///   naming the missing contract keyword.
    /// - Everything else (grovedb, versioning) surfaces as its native
    ///   `Error` variant.
    pub fn execute_document_ranked_request(
        &self,
        request: DocumentRankedRequest,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<DocumentRankedResponse, Error> {
        self.execute_document_ranked_request_and_add_to_operations(
            request,
            transaction,
            &mut vec![],
            platform_version,
        )
    }

    /// [`Self::execute_document_ranked_request`], for a caller that charges for what it reads. A
    /// proof adds nothing.
    pub fn execute_document_ranked_request_and_add_to_operations(
        &self,
        request: DocumentRankedRequest,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<DocumentRankedResponse, Error> {
        // No single index can serve two resolved buckets; rejected before
        // routing, as `DriveDocumentQuery::select_best_index` rejects them.
        refuse_several_window_selections(request.resolved_time_ranges, "ranked query")?;

        // A typed array's elements are keyed first: one pinned element
        // (`contains`) at most, since rankings under several are not merged
        // per document (see [`key_array_element_clauses`]).
        let where_clauses = key_array_element_clauses(
            request.where_clauses.to_vec(),
            request.document_type,
            false,
            platform_version,
        )?;
        let mode = detect_ranked_mode(
            &request.select,
            request.group_by,
            request.having,
            request.order_by,
            &where_clauses,
            RankedPaginationInputs {
                limit: request.limit,
                offset: request.offset,
                has_start_at: request.has_start_at,
            },
            platform_version,
        )?;

        let contract_id = request.contract.id_ref().to_buffer();
        let document_type_name = request.document_type.name().to_string();

        if request.prove {
            Ok(DocumentRankedResponse::Proof(
                self.execute_document_ranked_top_k_proof(
                    contract_id,
                    request.document_type,
                    document_type_name,
                    &mode,
                    request.resolved_time_ranges,
                    transaction,
                    platform_version,
                )?,
            ))
        } else {
            Ok(DocumentRankedResponse::Entries(
                self.execute_document_ranked_top_k_no_proof(
                    contract_id,
                    request.document_type,
                    document_type_name,
                    &mode,
                    request.resolved_time_ranges,
                    transaction,
                    drive_operations,
                    platform_version,
                )?,
            ))
        }
    }
}
