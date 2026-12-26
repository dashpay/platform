//! Sum-query dispatcher entry point.
//!
//! Parallels [`crate::query::drive_document_count_query::drive_dispatcher`]
//! for the sum surface. Routes a parsed [`DocumentSumRequest`] to one of
//! the per-mode executors based on the (where × mode × prove) triple,
//! exactly the way count's dispatcher does.
//!
//! `where_clauses_from_value` / `order_clauses_from_value` are wire-shape
//! adapters that the bench and the gRPC handler both use to convert the
//! CBOR-decoded `Value::Array` input into structured `Vec<WhereClause>` /
//! `Vec<OrderClause>`. Identical input contract to count.

use crate::config::DriveConfig;
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::drive_document_count_query::drive_dispatcher as count_dispatcher;
use crate::query::drive_document_sum_query::{
    DocumentSumMode, DocumentSumRequest, DocumentSumResponse, DriveDocumentSumQuery,
    RangeSumOptions, RangeSumWalkMode, SumMode,
};
use crate::query::sum_width::sum_in_64_bits;
use crate::query::{
    key_array_element_clauses, validate_and_canonicalize_where_clauses,
    validate_resolved_time_range_clause_shapes, OrderClause, WhereClause,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

fn effective_no_proof_distinct_limit(
    requested_limit: Option<u32>,
    drive_config: &DriveConfig,
) -> Result<u16, Error> {
    let effective_limit = requested_limit
        .unwrap_or(drive_config.default_query_limit as u32)
        .min(drive_config.max_query_limit as u32);

    if effective_limit == 0 {
        return Err(Error::Query(QuerySyntaxError::InvalidLimit(
            "effective distinct SUM limit must be greater than zero".to_string(),
        )));
    }

    // Both configuration limits are u16, and the `min` above bounds every
    // caller-supplied value to `max_query_limit` before this conversion.
    Ok(effective_limit as u16)
}

#[cfg(feature = "server")]
impl Drive {
    /// Server-side entry point for the sum surface. Routes a
    /// [`DocumentSumRequest`] to the appropriate executor based on the
    /// where-shape, requested mode, and `prove` flag.
    ///
    /// Mirrors [`Drive::execute_document_count_request`].
    pub fn execute_document_sum_request(
        &self,
        request: DocumentSumRequest,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<DocumentSumResponse, Error> {
        self.execute_document_sum_request_and_add_to_operations(
            request,
            transaction,
            &mut vec![],
            platform_version,
        )
    }

    /// [`Self::execute_document_sum_request`], for a caller that charges for what it reads. A proof adds nothing.
    pub fn execute_document_sum_request_and_add_to_operations(
        &self,
        mut request: DocumentSumRequest,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<DocumentSumResponse, Error> {
        // Canonicalize exactly as the count and joint dispatchers do (the
        // shared step in [`crate::query::canonicalize`]), so callers can
        // pass either the bounded pair form (`[f > A, f < B]`) or the
        // pre-merged `between*` form and get equivalent mode detection.
        // A typed array's elements are keyed first: several only when the
        // request answers per element (see [`key_array_element_clauses`]).
        request.where_clauses = key_array_element_clauses(
            std::mem::take(&mut request.where_clauses),
            request.document_type,
            matches!(request.mode, SumMode::GroupByIn),
            platform_version,
        )?;
        request.where_clauses =
            validate_and_canonicalize_where_clauses(request.where_clauses, platform_version)?;
        // Same provenance-vs-shape contract as the count and joint
        // dispatchers, anchored before mode detection just as there.
        validate_resolved_time_range_clause_shapes(
            &request.where_clauses,
            &request.resolved_time_ranges,
        )?;
        let resolved_mode = super::mode_detection::detect_sum_mode(&request, platform_version)?;

        let contract_id = request.contract.id().to_buffer();
        let document_type_name = request.document_type.name().to_string();
        let where_clauses = request.where_clauses;
        let resolved_time_ranges = request.resolved_time_ranges;
        let sum_property = request.sum_property;
        // Default direction is ascending; the first order clause's
        // direction (if any) wins. Mirrors count's analog.
        let order_by_ascending = request
            .order_clauses
            .first()
            .map(|c| c.ascending)
            .unwrap_or(true);

        match resolved_mode {
            DocumentSumMode::Total => {
                let entries = self.execute_document_sum_total_no_proof(
                    contract_id,
                    request.document_type,
                    document_type_name,
                    where_clauses,
                    &resolved_time_ranges,
                    sum_property,
                    transaction,
                    drive_operations,
                    platform_version,
                )?;
                // An unproven sum is read at 64 bits (`sum_width::element_sum`), so it fits
                // the response's 64 bits.
                let total = sum_in_64_bits(entries.first().and_then(|e| e.sum).unwrap_or(0))?;
                Ok(DocumentSumResponse::Aggregate(total))
            }
            DocumentSumMode::PerInValue => {
                let options = RangeSumOptions {
                    walk_mode: RangeSumWalkMode::Aggregate,
                    carrier_outer_limit: None,
                    left_to_right: order_by_ascending,
                };
                Ok(DocumentSumResponse::Entries(
                    self.execute_document_sum_per_in_value_no_proof(
                        contract_id,
                        request.document_type,
                        document_type_name,
                        where_clauses,
                        &resolved_time_ranges,
                        sum_property,
                        options,
                        transaction,
                        drive_operations,
                        platform_version,
                    )?,
                ))
            }
            DocumentSumMode::RangeNoProof => {
                let return_distinct = matches!(
                    request.mode,
                    SumMode::GroupByRange | SumMode::GroupByCompound
                );
                let walk_mode = if return_distinct {
                    RangeSumWalkMode::Distinct(effective_no_proof_distinct_limit(
                        request.limit,
                        request.drive_config,
                    )?)
                } else {
                    RangeSumWalkMode::Aggregate
                };
                let options = RangeSumOptions {
                    walk_mode,
                    carrier_outer_limit: None,
                    left_to_right: order_by_ascending,
                };
                let entries = self.execute_document_sum_range_no_proof(
                    contract_id,
                    request.document_type,
                    document_type_name,
                    where_clauses,
                    &resolved_time_ranges,
                    sum_property,
                    options,
                    transaction,
                    drive_operations,
                    platform_version,
                )?;
                if matches!(request.mode, SumMode::Aggregate) {
                    let total = sum_in_64_bits(entries.first().and_then(|e| e.sum).unwrap_or(0))?;
                    Ok(DocumentSumResponse::Aggregate(total))
                } else {
                    Ok(DocumentSumResponse::Entries(entries))
                }
            }
            DocumentSumMode::RangeProof
            | DocumentSumMode::RangeDistinctProof
            | DocumentSumMode::PointLookupProof
            | DocumentSumMode::RangeAggregateCarrierProof => {
                // The request-only plan the SDK's verifier makes too: the
                // primary-key route or the covering index, and the limit the
                // path query carries (see `SumProofPlan`).
                //
                // Validate-don't-clamp limit policy on the prove path:
                // client-side proof reconstruction needs the EXACT limit the
                // server applied to the path query (the SDK rebuilds the same
                // `SizedQuery::limit` for merk-root recomputation), so a limit
                // above `max_query_limit` is refused rather than clamped. The
                // distinct walk's unset limit falls back to the compile-time
                // `DEFAULT_QUERY_LIMIT`, NOT the operator-tunable
                // `default_query_limit`; the carrier's stays unset (an
                // unbounded outer walk). `max_query_limit` still gates the
                // request as a DoS-protection knob, but never shapes proof
                // bytes. The distinct and carrier walks run in the first
                // `order_by` clause's direction, ascending by default.
                // Mirrors count's prove-path policy.
                let plan = DriveDocumentSumQuery::proof_plan(
                    &request.document_type,
                    &where_clauses,
                    &resolved_time_ranges,
                    &sum_property,
                    resolved_mode,
                    &request.order_clauses,
                    request.limit,
                    Some(request.drive_config.max_query_limit),
                    platform_version,
                )?;
                Ok(DocumentSumResponse::Proof(
                    self.execute_document_sum_proof(
                        contract_id,
                        request.document_type,
                        document_type_name,
                        where_clauses,
                        sum_property,
                        plan,
                        false,
                        transaction,
                        platform_version,
                    )?,
                ))
            }
        }
    }
}

// `detect_sum_mode` lives in the versioned
// [`mode_detection`](super::mode_detection) module — the routing
// table is consensus-relevant on the query surface and protocol
// versions that change it must do so behind a method-version bump.

/// Parse the wire-CBOR `Value::Array` shape into structured
/// `Vec<WhereClause>`. Delegates to count's parser.
pub fn where_clauses_from_value(
    value: &Value,
    platform_version: &PlatformVersion,
) -> Result<Vec<WhereClause>, Error> {
    count_dispatcher::where_clauses_from_value(value, platform_version)
}

/// Parse the wire-CBOR `Value::Array` shape into structured
/// `Vec<OrderClause>`. Delegates to count's parser.
pub fn order_clauses_from_value(value: &Value) -> Result<Vec<OrderClause>, Error> {
    crate::query::drive_document_count_query::drive_dispatcher::order_clauses_from_value(value)
}

#[cfg(test)]
mod tests {
    use super::effective_no_proof_distinct_limit;
    use crate::config::DriveConfig;

    #[test]
    fn no_proof_distinct_limit_uses_the_default_and_clamps_to_the_maximum() {
        let config = DriveConfig {
            default_query_limit: 25,
            max_query_limit: 100,
            ..DriveConfig::default()
        };

        assert_eq!(
            effective_no_proof_distinct_limit(None, &config).unwrap(),
            25
        );
        assert_eq!(
            effective_no_proof_distinct_limit(Some(7), &config).unwrap(),
            7
        );
        assert_eq!(
            effective_no_proof_distinct_limit(Some(10_000), &config).unwrap(),
            100
        );

        let disabled = DriveConfig {
            max_query_limit: 0,
            ..config
        };
        assert!(effective_no_proof_distinct_limit(None, &disabled).is_err());
    }
}
