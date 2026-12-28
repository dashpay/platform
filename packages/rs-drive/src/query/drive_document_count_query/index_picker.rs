//! Index pickers for the count query.
//!
//! Pure functions on the document type's index map + where clauses;
//! no Drive, no proof. Picks a covering index for a given query
//! shape, returning `None` if no index can serve the query.
//!
//! The clauses must already be keyed by
//! [`key_array_element_clauses`](crate::query::key_array_element_clauses),
//! which judges a clause on a typed array: a keyed element read and a raw
//! `==` or `in` on the array look alike here, and both select the array's
//! index, whose entries are per element.

use super::super::conditions::WhereClause;
use super::{
    document_count_chain_position, point_count_reads_documents,
    prefix_to_last_count_reads_documents, terminal_reads_documents, DriveDocumentCountQuery,
};
use crate::query::ResolvedTimeRange;
use crate::query::{aggregate_index_admissible_for_query, pins_reach_chain, SkipIfAbsentBinding};
use dpp::data_contract::document_type::Index;
use dpp::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

impl DriveDocumentCountQuery<'_> {
    /// Finds a `countable: true` index whose properties **exactly match** the
    /// indexable (Equal/In) where-clause fields — every index property has a
    /// corresponding clause AND every clause's field appears in the index —
    /// or, failing that, a `rangeCountable: true` index whose properties
    /// match the clause fields **plus one trailing free property** — or,
    /// failing that, an index with a prefix-level ranking
    /// (`rankedCountable: { at }`) whose count-bearing chain reaches the
    /// deepest pinned property, serving contiguous pins of **any** depth.
    ///
    /// Exact coverage is the preferred contract for both no-proof and prove
    /// count paths: a countable index counts exactly what it indexes. The
    /// prefix-to-last fallback exists because a `rangeCountable` index also
    /// maintains one aggregate no exact-coverage query can reach — its
    /// terminal property-name tree is count-bearing, and that tree's own
    /// element carries the **whole-prefix** total (every last-property value
    /// tree contributes its count to it). So `count WHERE hashtag == X` on
    /// `[hashtag, postId]` is one element read at `…/hashtag/X/postId`, not
    /// a walk — the same shape as the exact form, one level up. Any other
    /// partial coverage stays rejected: intermediate levels carry no
    /// aggregates, so there is nothing cheap to read.
    ///
    /// A `summableOffCountIndex` index is a candidate in all three forms
    /// through its sums, its document counts: countable or not, its counters'
    /// trees always sum ([`document_count_chain_position`] for the chain).
    ///
    /// Returns `None` if:
    /// - Any where clause uses an operator other than `Equal` / `In`.
    /// - The set of indexable where-clause fields neither exactly equals the
    ///   property set of a `countable: true` index nor exactly covers all
    ///   but the last property of a `rangeCountable: true` index.
    ///
    /// For the `documents_countable: true` case (total count with no where
    /// clauses), the dispatcher reads the document-type primary-key tree's
    /// CountTree directly — that path doesn't use this picker because no
    /// index is involved.
    ///
    /// `resolved_time_ranges` names the fields whose equality clause was
    /// produced by `IN_TIME_RANGE` resolution (see
    /// [`crate::query::resolve_time_range_bucket_clause`]); it gates which
    /// indexes are candidates at all — see
    /// [`index_admissible_for_resolved_time_range`](crate::query::index_admissible_for_resolved_time_range).
    pub fn find_countable_index_for_where_clauses<'b>(
        indexes: &'b BTreeMap<String, Index>,
        where_clauses: &[WhereClause],
        resolved_time_ranges: &[ResolvedTimeRange],
        platform_version: &PlatformVersion,
    ) -> Option<&'b Index> {
        // A skip index serves only a query binding every skip property
        // ([`index_admissible_for_skip_if_absent`](crate::query::index_admissible_for_skip_if_absent)): a prefix match may stop
        // above a deep one.
        let skip_bindings = SkipIfAbsentBinding::for_where_clauses(where_clauses);
        if Self::has_unsupported_operator(where_clauses) {
            return None;
        }

        let indexable_fields: BTreeSet<&str> = where_clauses
            .iter()
            .filter(|wc| Self::is_indexable_for_count(wc.operator))
            .map(|wc| wc.field.as_str())
            .collect();

        // Need a clause for every property of the index, so empty
        // `indexable_fields` only matches an empty-properties index
        // (which doesn't exist — indexes always have at least one
        // property — so empty where clauses never match here).
        if indexable_fields.is_empty() {
            return None;
        }

        for index in indexes.values() {
            // A time-range index holds one entry per bucket containing the
            // document, keyed by bucket start: counting over it multi-counts
            // every document unless the query pins a single bucket, and only
            // a resolution-produced equality does that. Conversely a raw
            // clause must never bind to bucket keys.
            if !aggregate_index_admissible_for_query(
                index,
                indexable_fields.len(),
                resolved_time_ranges,
                &skip_bindings,
                platform_version,
            ) {
                continue;
            }
            if !point_count_reads_documents(index) {
                continue;
            }
            if index.properties.len() != indexable_fields.len() {
                continue;
            }
            // Match every index position to a field. The candidate check
            // handles coverage in the other direction.
            let all_covered = index
                .properties
                .iter()
                .all(|prop| indexable_fields.contains(prop.name.as_str()));
            if all_covered {
                return Some(index);
            }
        }

        // Prefix-to-last fallback: exactly the first `len - 1` properties
        // are covered and the last one is free — servable only when the
        // terminal property-name tree is count-bearing, i.e.
        // `rangeCountable`. The exact form above stays preferred so a
        // shorter exact index (one merk layer cheaper) keeps winning when
        // both exist. Position matters here, unlike the set-equality
        // form: a clause on the LAST property with an earlier one free is
        // not a prefix and reads nothing meaningful.
        for index in indexes.values() {
            if !aggregate_index_admissible_for_query(
                index,
                indexable_fields.len(),
                resolved_time_ranges,
                &skip_bindings,
                platform_version,
            ) {
                continue;
            }
            // The terminal property-name tree's own element: its count on a
            // range-countable index, its sum on a `summableOffCountIndex`
            // index (where every index is sum-bearing). A ranked terminal is
            // skipped until grovedb's dispatch admits indexed elements; a
            // prefix-level ranking (`rankedCountable: { at }`) keeps its
            // terminal non-indexed and stays servable.
            if !prefix_to_last_count_reads_documents(index) {
                continue;
            }
            let Some(leading_len) = index.properties.len().checked_sub(1) else {
                continue;
            };
            if leading_len != indexable_fields.len() || leading_len == 0 {
                continue;
            }
            let leading_covered = index.properties[..leading_len]
                .iter()
                .all(|prop| indexable_fields.contains(prop.name.as_str()));
            if leading_covered {
                return Some(index);
            }
        }

        // At-chain value-tree fallback: on an index with a prefix-level
        // ranking (`rankedCountable: { at }`), every level from the
        // shallowest `at` property down is count-bearing — its value
        // trees are `CountTree`s whose count IS the whole-subtree total
        // — so contiguous pins of ANY depth k landing at or below that
        // level are servable by reading the deepest pin's value tree
        // element. This also covers what the loop above cannot: a
        // ranked-terminal (`at` + boolean) index, since the value-tree
        // read never touches the indexed property-name tree grovedb
        // refuses to return. Pins landing ABOVE the shallowest `at`
        // level stay rejected — those levels are plain trees.
        for index in indexes.values() {
            if !aggregate_index_admissible_for_query(
                index,
                indexable_fields.len(),
                resolved_time_ranges,
                &skip_bindings,
                platform_version,
            ) {
                continue;
            }
            if !point_count_reads_documents(index) {
                continue;
            }
            let pin_depth = indexable_fields.len();
            // An average ranking's chain carries the counts as well, and a
            // `summableOffCountIndex` index's sum chain its document counts.
            if !pins_reach_chain(index, pin_depth, document_count_chain_position(index)) {
                continue;
            }
            let leading_covered = index.properties[..pin_depth]
                .iter()
                .all(|prop| indexable_fields.contains(prop.name.as_str()));
            if leading_covered {
                return Some(index);
            }
        }

        None
    }

    /// Finds a `range_countable` index that can serve a range-count query.
    ///
    /// Match criteria:
    /// - All `Equal`/`In` where-clause fields form a prefix of the index
    ///   properties.
    /// - There is exactly one range-operator where-clause, on a property
    ///   that is the *last* property of the index (the IndexLevel
    ///   terminator). This is the property whose values get walked.
    /// - The index has `range_countable = true` and `countable.is_countable()`,
    ///   or is a `summableOffCountIndex` index, read through its range sums
    ///   ([`Self::counter_sums_query`]) since its count trees count groups.
    ///
    /// Returns `None` if no such index exists or if there's more than one
    /// range operator in the where clauses (which would require nested range
    /// walks the current model doesn't support). Pure point-lookup queries
    /// (no range operator) should fall back to
    /// [`Self::find_countable_index_for_where_clauses`].
    ///
    /// `resolved_time_ranges` gates the candidate set exactly as in
    /// [`Self::find_countable_index_for_where_clauses`]. A resolved field
    /// never arrives as a range clause — resolution always produces an
    /// equality — so with a non-empty list the only bucketed index this can
    /// return is one whose resolved equality is a prefix property and whose
    /// range terminator is a different property. That is the intended shape:
    /// a range over one property within a single time bucket.
    pub fn find_range_countable_index_for_where_clauses<'b>(
        indexes: &'b BTreeMap<String, Index>,
        where_clauses: &[WhereClause],
        resolved_time_ranges: &[ResolvedTimeRange],
        platform_version: &PlatformVersion,
    ) -> Option<&'b Index> {
        // A skip index serves only a query binding every skip property
        // ([`index_admissible_for_skip_if_absent`](crate::query::index_admissible_for_skip_if_absent)): a prefix match may stop
        // above a deep one.
        let skip_bindings = SkipIfAbsentBinding::for_where_clauses(where_clauses);
        let range_clauses: Vec<&WhereClause> = where_clauses
            .iter()
            .filter(|wc| Self::is_range_operator(wc.operator))
            .collect();
        // Accept either:
        // - 1 range clause (Q7 / G4 / G5 / G7 — the range is the
        //   terminator; prefix props use `==` or `In`).
        // - 2 range clauses on distinct fields (G8 — outer range on
        //   an index prefix property, inner range on the terminator;
        //   the carrier-aggregate proof shape introduced by grovedb
        //   PR #664).
        let (outer_range_field, terminator_range_clause) = match range_clauses.len() {
            1 => (None, range_clauses[0]),
            2 => {
                // The two ranges must be on different fields — same-
                // field two-sided ranges are flattened by the parser
                // into `between*` and arrive with one clause.
                if range_clauses[0].field == range_clauses[1].field {
                    return None;
                }
                // One of the two must be on an index's terminator; the
                // other becomes the outer carrier dimension. We pick
                // the terminator below by walking each candidate
                // index's property order — defer choosing here.
                (
                    Some((
                        range_clauses[0].field.as_str(),
                        range_clauses[1].field.as_str(),
                    )),
                    range_clauses[0], // placeholder, refined per-index below
                )
            }
            _ => return None,
        };

        // Reject any operator that's neither indexable (Equal/In) nor a
        // range operator — anything else has no defined count semantics.
        if where_clauses.iter().any(|wc| {
            !Self::is_indexable_for_count(wc.operator) && !Self::is_range_operator(wc.operator)
        }) {
            return None;
        }

        let prefix_fields: BTreeSet<&str> = where_clauses
            .iter()
            .filter(|wc| Self::is_indexable_for_count(wc.operator))
            .map(|wc| wc.field.as_str())
            .collect();

        for index in indexes.values() {
            // Same admissibility rule as the point-lookup picker: bucketed
            // indexes store one entry per containing bucket, so only a query
            // pinned to a single bucket by a resolution-produced equality may
            // walk them, and raw clauses may never bind to bucket keys.
            if !aggregate_index_admissible_for_query(
                index,
                index.properties.len(),
                resolved_time_ranges,
                &skip_bindings,
                platform_version,
            ) {
                continue;
            }
            if !terminal_reads_documents(index) {
                continue;
            }

            // For the two-range case, the terminator's field must be
            // one of the two range fields, and the other range field
            // must be the index's first property (the carrier
            // dimension).
            if let Some((field_a, field_b)) = outer_range_field {
                let terminator = index.properties.last()?;
                let first = index.properties.first()?;
                // Determine which range field is the terminator.
                let (outer_field, _terminator_field) = if terminator.name == field_a {
                    (field_b, field_a)
                } else if terminator.name == field_b {
                    (field_a, field_b)
                } else {
                    continue;
                };
                if first.name != outer_field {
                    continue;
                }
                // Any Equal/In prefix clauses must sit between the
                // first (outer-range) and last (terminator-range)
                // properties. For the widget contract there are no
                // such middle properties on byBrandColor, but the
                // builder handles the general case.
                let intermediate_props = &index.properties[1..index.properties.len() - 1];
                let mut intermediate_props_ok = true;
                for prop in intermediate_props {
                    if !prefix_fields.contains(prop.name.as_str()) {
                        intermediate_props_ok = false;
                        break;
                    }
                }
                // Strict-coverage check, mirroring sum's picker: every
                // Equal/In prefix field must appear in the index's
                // intermediate properties. Without this
                // `intermediate_props.len() == prefix_fields.len()` guard,
                // a query with extra prefix fields would silently pick an
                // index that *doesn't* cover them — the carrier path-query
                // builder iterates only index properties, so the uncovered
                // clause would simply be dropped and the per-group counts
                // would span all its values (an over-broad result that
                // even verifies, since the verifier rebuilds the same
                // path query from the same picker).
                if intermediate_props_ok && intermediate_props.len() == prefix_fields.len() {
                    return Some(index);
                }
                continue;
            }

            // Single-range case (the original logic): prefix matches
            // must come first, followed by the range property as the
            // LAST element.
            let mut prefix_len = 0usize;
            for prop in &index.properties {
                if prefix_fields.contains(prop.name.as_str()) {
                    prefix_len += 1;
                } else {
                    break;
                }
            }
            if prefix_len < prefix_fields.len() {
                continue;
            }
            if prefix_len + 1 != index.properties.len() {
                // Range property must be the terminator (last property).
                continue;
            }
            let range_prop = &index.properties[prefix_len];
            if range_prop.name == terminator_range_clause.field {
                return Some(index);
            }
        }

        None
    }
}
