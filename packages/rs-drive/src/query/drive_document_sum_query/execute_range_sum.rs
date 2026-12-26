//! Range execution paths for the sum query. Parallels count's
//! `execute_range_count.rs`.
//!
//! - [`DriveDocumentSumQuery::execute_range_sum_no_proof`] — Rust-side
//!   walk via `query_aggregate_sum` (or per-In fan-out for compound
//!   shapes), returning a single `Aggregate` entry or per-(in_key, key)
//!   distinct entries without a proof.
//! - [`DriveDocumentSumQuery::execute_aggregate_sum_with_proof`] —
//!   grovedb `AggregateSumOnRange` proof, returning a single i64
//!   verified out of the proof.
//! - [`DriveDocumentSumQuery::execute_distinct_sum_with_proof`] —
//!   regular range proof against the `ProvableSumTree`, returning
//!   per-key `KVSum` ops bound to the merk root.

use super::{DriveDocumentSumQuery, RangeSumOptions, RangeSumWalkMode, SumEntry};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::sum_width::{element_sum, sum_in_64_bits};
use crate::query::{
    aggregate_or_zero_when_absent, index_keeps_empty_groups, is_absent_path, WhereClause,
    WhereOperator,
};
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;
use grovedb_costs::CostContext;

impl DriveDocumentSumQuery<'_> {
    /// The sum the aggregate path query `path_query` selects, read at the width the
    /// document type keeps its sums in: a type that keeps them in 128 bits is read through
    /// the entry point that returns one, as the 64-bit one refuses its trees, and the sum
    /// is returned when it fits the 64 bits a sum result carries. An absent path reads zero
    /// where the verifier of the same total reads it so (`aggregate_or_zero_when_absent`).
    ///
    /// The width is the type's, also for the counters of a `summableOffCountIndex` index
    /// (`DriveDocumentCountQuery::counter_sums_query`), which keep 64-bit sums: such an index
    /// is only declared on an indexOnly type, which declares no `documentsSummable`, and its
    /// type's other summing indexes sum the same counts, so the type sums no property and
    /// keeps no big sums.
    fn read_aggregate_sum(
        &self,
        drive: &Drive,
        path_query: &grovedb::PathQuery,
        range_total_verifier: dpp::version::FeatureVersion,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<i64, Error> {
        let grove_version = &platform_version.drive.grove_version;
        if self.document_type.uses_big_sums() {
            let value = drive
                .grove
                .query_aggregate_big_sum(path_query, transaction, grove_version);
            let sum: i128 = aggregate_or_zero_when_absent(
                drive,
                &path_query.path,
                value,
                range_total_verifier,
                transaction,
                drive_operations,
                platform_version,
            )?;
            return sum_in_64_bits(sum);
        }
        let value = drive
            .grove
            .query_aggregate_sum(path_query, transaction, grove_version);
        aggregate_or_zero_when_absent(
            drive,
            &path_query.path,
            value,
            range_total_verifier,
            transaction,
            drive_operations,
            platform_version,
        )
    }

    /// Range-aware sum walk against a `rangeSummable: true` index.
    ///
    /// Mirror of count's `execute_range_count_no_proof`. Routing:
    /// - **Flat summed** (no `In`, distinct=false): single
    ///   `query_aggregate_sum` call against the merk-level
    ///   `AggregateSumOnRange` primitive. O(log n).
    /// - **Compound summed** (`In` on prefix, distinct=false): per-In
    ///   fan-out — one `query_aggregate_sum` call per matched In
    ///   branch, summed in Rust.
    /// - **Distinct mode** (`distinct=true`): walks the unified
    ///   `distinct_sum_path_query` and emits one entry per matched
    ///   `(in_key, key)` pair, leaving out the groups summing to zero
    ///   except over an index that can hold empty groups
    ///   (`index_keeps_empty_groups`, see the walk).
    pub fn execute_range_sum_no_proof(
        &self,
        drive: &Drive,
        options: &RangeSumOptions,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<SumEntry>, Error> {
        let drive_version = &platform_version.drive;
        let has_in_on_prefix = self
            .where_clauses
            .iter()
            .any(|wc| wc.operator == WhereOperator::In);

        if matches!(options.walk_mode, RangeSumWalkMode::Aggregate) {
            // An absent value reads zero as the proof of the same total
            // verifies it (`aggregate_or_zero_when_absent`).
            let range_total_verifier = platform_version
                .drive
                .methods
                .verify
                .document_sum
                .verify_aggregate_sum_proof;
            if has_in_on_prefix {
                // Enforce exactly one `In` clause. Without this, a request
                // with multiple In filters would silently use only the
                // first and drop the rest, producing an over-broad total.
                let in_clauses: Vec<&WhereClause> = self
                    .where_clauses
                    .iter()
                    .filter(|wc| wc.operator == WhereOperator::In)
                    .collect();
                if in_clauses.len() != 1 {
                    return Err(Error::Query(
                        QuerySyntaxError::InvalidWhereClauseComponents(
                            "compound summed range sum path requires exactly one `in` clause",
                        ),
                    ));
                }
                let in_clause = in_clauses[0];
                let in_values = in_clause.in_values().into_data_with_error()??;
                let other_clauses: Vec<WhereClause> = self
                    .where_clauses
                    .iter()
                    .filter(|wc| wc.operator != WhereOperator::In)
                    .cloned()
                    .collect();

                let mut total: i64 = 0;
                let mut seen_keys: std::collections::BTreeSet<Vec<u8>> =
                    std::collections::BTreeSet::new();
                for value in in_values.iter() {
                    let key_bytes = self.document_type.serialize_value_for_key(
                        in_clause.field.as_str(),
                        value,
                        platform_version,
                    )?;
                    if !seen_keys.insert(key_bytes) {
                        continue;
                    }

                    let mut clauses_for_value = other_clauses.clone();
                    clauses_for_value.push(WhereClause {
                        field: in_clause.field.clone(),
                        operator: WhereOperator::Equal,
                        value: value.clone(),
                    });
                    let per_value_query = DriveDocumentSumQuery {
                        document_type: self.document_type,
                        contract_id: self.contract_id,
                        document_type_name: self.document_type_name.clone(),
                        index: self.index,
                        where_clauses: clauses_for_value,
                        sum_property: self.sum_property.clone(),
                    };
                    let path_query = per_value_query.aggregate_sum_path_query(platform_version)?;
                    let sum = per_value_query.read_aggregate_sum(
                        drive,
                        &path_query,
                        range_total_verifier,
                        transaction,
                        drive_operations,
                        platform_version,
                    )?;
                    // Use `checked_add` rather than `saturating_add` so an
                    // overflowed aggregate fails deterministically instead
                    // of silently clamping at i64::MAX. The proof-side
                    // verifier sees the same overflow at the same point
                    // (the grovedb primitive itself returns i64), so
                    // refusing here keeps prover and verifier in sync
                    // on the rejection rather than letting the no-proof
                    // path return a value the proof path would reject.
                    total = total.checked_add(sum).ok_or_else(|| {
                        Error::Query(QuerySyntaxError::Unsupported(
                            "compound In-on-prefix range-sum overflowed i64 when summing \
                             per-In aggregates. Narrow the query (smaller In set, narrower \
                             range) or use multiple queries and combine client-side."
                                .to_string(),
                        ))
                    })?;
                }
                return Ok(vec![SumEntry {
                    in_key: None,
                    key: Vec::new(),
                    sum: Some(i128::from(total)),
                }]);
            }
            // Flat summed (no In on prefix): single aggregate read.
            let path_query = self.aggregate_sum_path_query(platform_version)?;
            let sum = self.read_aggregate_sum(
                drive,
                &path_query,
                range_total_verifier,
                transaction,
                drive_operations,
                platform_version,
            )?;
            return Ok(vec![SumEntry {
                in_key: None,
                key: Vec::new(),
                sum: Some(i128::from(sum)),
            }]);
        }

        let RangeSumWalkMode::Distinct(distinct_limit) = options.walk_mode else {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "aggregate range sums must return before the distinct storage walk",
            )));
        };
        let path_query = self.distinct_sum_path_query(
            Some(distinct_limit),
            options.left_to_right,
            platform_version,
        )?;
        let base_path_len = path_query.path.len();

        let result = drive.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryPathKeyElementTrioResultType,
            drive_operations,
            drive_version,
        );
        let elements = match result {
            Ok((elements, _)) => elements,
            Err(error) if is_absent_path(&error) => {
                return Ok(Vec::new());
            }
            Err(e) => return Err(e),
        };

        let keeps_empty_groups = index_keeps_empty_groups(self.document_type, self.index);
        let mut entries: Vec<SumEntry> = Vec::new();
        for triple in elements.to_path_key_elements() {
            let (path, key, element) = triple;
            let sum = element_sum(&element)?;
            // Zero groups are kept where an index can hold empty groups
            // (see the helper), as the distinct proof keeps them: the walk's
            // limit counted them, so leaving them out would shorten the page.
            // Every other index leaves out its zero sums, as before.
            if sum == 0 && !keeps_empty_groups {
                continue;
            }
            let in_key = if has_in_on_prefix && path.len() > base_path_len {
                Some(path[base_path_len].clone())
            } else {
                None
            };
            entries.push(SumEntry {
                in_key,
                key,
                sum: Some(i128::from(sum)),
            });
        }

        Ok(entries)
    }

    /// Generates a grovedb `AggregateSumOnRange` proof for a range-sum
    /// query against a `rangeSummable` index. Returned proof bytes
    /// verify via `GroveDb::verify_aggregate_sum_query` yielding
    /// `(root_hash, i64 sum)`.
    pub fn execute_aggregate_sum_with_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let drive_version = &platform_version.drive;
        let path_query = self.aggregate_sum_path_query(platform_version)?;
        let CostContext { value, cost: _ } = drive.grove.get_proved_path_query(
            &path_query,
            None,
            transaction,
            &drive_version.grove_version,
        );
        let proof = value.map_err(|e| Error::GroveDB(Box::new(e)))?;
        Ok(proof)
    }

    /// Per-distinct-key range-sum proof against this query's
    /// `rangeSummable` index. Mirror of count's
    /// `execute_distinct_count_with_proof`, through
    /// `distinct_sum_path_query`.
    pub fn execute_distinct_sum_with_proof(
        &self,
        drive: &Drive,
        limit: u16,
        left_to_right: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let drive_version = &platform_version.drive;
        let path_query =
            self.distinct_sum_path_query(Some(limit), left_to_right, platform_version)?;
        let CostContext { value, cost: _ } = drive.grove.get_proved_path_query(
            &path_query,
            None,
            transaction,
            &drive_version.grove_version,
        );
        let proof = value.map_err(|e| Error::GroveDB(Box::new(e)))?;
        Ok(proof)
    }

    /// Generates a grovedb leaf-PCPS `AggregateCountAndSumOnRange`
    /// proof for a combined count + sum range query against an index
    /// that declares BOTH `rangeCountable: true` AND `rangeSummable:
    /// true`. Returned proof bytes verify via
    /// `GroveDb::verify_aggregate_count_and_sum_query` yielding
    /// `(root_hash, u64 count, i64 sum)` — the load-bearing primitive
    /// for the [average-index-examples chapter]
    /// (../../../../book/src/drive/average-index-examples.md)'s
    /// Query 5 ("Class Trend"). PCPS-only: the terminator's value tree
    /// MUST be a `ProvableCountProvableSumTree`; lighter
    /// (CountSumTree / ProvableCountSumTree / ProvableSumTree)
    /// terminators are rejected at the grovedb merk-gate.
    ///
    /// Leaf analog of
    /// [`Self::execute_carrier_aggregate_count_and_sum_with_proof`]:
    /// same primitive, no outer `In` fan-out — single
    /// `(count, sum)` per proof rather than per-In-key `(count, sum)`
    /// triples.
    pub fn execute_aggregate_count_and_sum_with_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let drive_version = &platform_version.drive;
        let path_query = self.aggregate_count_and_sum_path_query(platform_version)?;
        let CostContext { value, cost: _ } = drive.grove.get_proved_path_query(
            &path_query,
            None,
            transaction,
            &drive_version.grove_version,
        );
        let proof = value.map_err(|e| Error::GroveDB(Box::new(e)))?;
        Ok(proof)
    }

    /// Generates a grovedb **carrier** `AggregateSumOnRange` proof
    /// for `In + range` queries with `group_by = [in_field]` (and the
    /// `RangeAggregateCarrierProof` mode in general). Sum analog of
    /// count's
    /// [`crate::query::drive_document_count_query::DriveDocumentCountQuery::execute_carrier_aggregate_count_with_proof`].
    ///
    /// Builds the carrier `PathQuery` via
    /// [`Self::carrier_aggregate_sum_path_query`] and asks grovedb
    /// for a proof. The proof commits one aggregate sum per resolved
    /// In branch; verified client-side via
    /// `GroveDb::verify_aggregate_sum_query_per_key` (grovedb PR #670
    /// head `e98bab5f`), which returns `(RootHash, Vec<(Vec<u8>, i64)>)`.
    ///
    /// `left_to_right` and `limit` are byte-load-bearing — they are
    /// part of the `PathQuery` bytes the verifier rebuilds. See count's
    /// analog for the rationale.
    pub fn execute_carrier_aggregate_sum_with_proof(
        &self,
        drive: &Drive,
        limit: Option<u16>,
        left_to_right: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let drive_version = &platform_version.drive;
        let path_query =
            self.carrier_aggregate_sum_path_query(limit, left_to_right, platform_version)?;
        let CostContext { value, cost: _ } = drive.grove.get_proved_path_query(
            &path_query,
            None,
            transaction,
            &drive_version.grove_version,
        );
        let proof = value.map_err(|e| Error::GroveDB(Box::new(e)))?;
        Ok(proof)
    }

    /// Combined PCPS carrier proof:
    /// `AggregateCountAndSumOnRange`-on-carrier. Sum-and-count analog
    /// of [`Self::execute_carrier_aggregate_sum_with_proof`]. Requires
    /// the chosen index to declare BOTH `rangeCountable: true` AND
    /// `rangeSummable: true` so the terminator's value tree is a
    /// `ProvableCountProvableSumTree`.
    ///
    /// Returns proof bytes the verifier maps to
    /// `Vec<(Vec<u8>, u64, i64)>` via
    /// `GroveDb::verify_aggregate_count_and_sum_query_per_key` (grovedb
    /// PR #670 head `e98bab5f`) — one `(in_key, count, sum)` triple
    /// per resolved In branch.
    pub fn execute_carrier_aggregate_count_and_sum_with_proof(
        &self,
        drive: &Drive,
        limit: Option<u16>,
        left_to_right: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        let drive_version = &platform_version.drive;
        let path_query = self.carrier_aggregate_count_and_sum_path_query(
            limit,
            left_to_right,
            platform_version,
        )?;
        let CostContext { value, cost: _ } = drive.grove.get_proved_path_query(
            &path_query,
            None,
            transaction,
            &drive_version.grove_version,
        );
        let proof = value.map_err(|e| Error::GroveDB(Box::new(e)))?;
        Ok(proof)
    }
}
