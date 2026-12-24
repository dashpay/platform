//! `FromProof` + `Fetch` for [`DocumentSum`] — the single-value
//! aggregate sum view of the unified `getDocuments` endpoint.
//!
//! Sum-side analog of [`super::document_count`]. Callers build a
//! `DocumentQuery` with `.with_select(Select::Sum)` and
//! `.with_select_field("amount")`; whatever the request shape,
//! this impl returns a single `i128` (the aggregate sum).
//!
//! Empty entries (verifier emitted `None` for a queried-but-absent
//! branch) contribute 0 to the sum via `filter_map(|e| e.sum)`.
//!
//! A `containsAny` over several elements of a typed array is refused, even
//! grouped by the array: folded, a document holding two of the elements would
//! be summed twice. `DocumentSplitSums` keeps one sum per element.
//!
//! Overflow handling: the fold uses [`i128::checked_add`] and returns
//! an `UnusableVerifiedResult` on overflow rather than panicking (debug) or
//! wrapping (release). A grovedb sum-tree's per-node aggregate
//! itself fits in its tree's width (64 or 128 bits) by construction,
//! and a multi-entry fold across carrier-aggregate / distinct branches
//! of 64-bit document values stays far inside 128 bits; the check
//! surfaces the theoretical overflow explicitly so callers can switch
//! to `DocumentSplitSums` (which preserves per-branch sums and lets
//! the caller pick its own arithmetic).

use crate::documents::document_query::DocumentQuery;
use crate::documents::sum_proof_helpers::{
    assert_select_is_sum, check_sum_request, verify_sum_query,
};
use dapi_grpc::platform::v0::{GetDocumentsResponse, Proof, ResponseMetadata};
use dash_context_provider::ContextProvider;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use drive_proof_verifier::{DocumentSum, FromProof, SumEntry};

/// Fold per-branch sums into a single `i128`. Returns `UnusableVerifiedResult`
/// on overflow rather than panicking (debug) or wrapping (release): the entries
/// are verified, so every honest node's answer overflows alike.
/// Extracted into a free function so the overflow path is
/// unit-testable without driving a full proof flow.
fn fold_sum_entries(entries: &[SumEntry]) -> Result<i128, drive_proof_verifier::Error> {
    let mut total: i128 = 0;
    for e in entries {
        if let Some(s) = e.sum {
            total = total.checked_add(s).ok_or_else(|| {
                drive_proof_verifier::Error::UnusableVerifiedResult {
                    reason: "DocumentSum: i128 overflow folding per-branch sums into a single \
                        aggregate. The proof itself verified, but the requested sum \
                        doesn't fit in i128. Use DocumentSplitSums to receive per-branch \
                        sums and fold them with your own arithmetic."
                        .to_string(),
                }
            })?;
        }
    }
    Ok(total)
}

impl FromProof<DocumentQuery> for DocumentSum {
    type Request = DocumentQuery;
    type Response = GetDocumentsResponse;

    /// One total adds up every verified entry, so the verifier refuses a `containsAny`
    /// that reads several elements of a typed array even grouped by the array, which
    /// the server answers with one total per element.
    fn check_request(
        request: &Self::Request,
        platform_version: &PlatformVersion,
    ) -> Result<(), drive_proof_verifier::Error> {
        check_sum_request(request, true, platform_version)
    }

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), drive_proof_verifier::Error>
    where
        Self: 'a,
    {
        let request: Self::Request = request.into();
        assert_select_is_sum(&request)?;
        let response: Self::Response = response.into();
        let (entries, mtd, proof) =
            verify_sum_query(request, response, true, network, platform_version, provider)?;
        // Fold per-branch sums into a single `i128` using
        // `checked_add` (via `fold_sum_entries`). A multi-entry
        // fold (carrier-aggregate across many In branches, or
        // distinct-mode across many range buckets) can in
        // principle overflow even though each branch is itself a
        // valid grovedb sum value. Surface this as an
        // `UnusableVerifiedResult` rather than panicking (debug) or
        // wrapping (release) — callers can switch to
        // `DocumentSplitSums` to preserve per-branch numbers.
        let sum = match entries {
            None => None,
            Some(es) => Some(DocumentSum(fold_sum_entries(&es)?)),
        };
        Ok((sum, mtd, proof))
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the SUM fold. The fold logic is extracted
    //! into `fold_sum_entries` so we can pin its overflow
    //! behavior without driving a full proof flow.

    use super::*;

    fn entry(in_key: Option<Vec<u8>>, sum: Option<i128>) -> SumEntry {
        SumEntry {
            in_key,
            key: vec![0u8],
            sum,
        }
    }

    /// Single in-range branch: fold returns the branch's value.
    /// Smoke test that the helper hasn't regressed on the
    /// non-overflow path. Mirrors `verify_count_query`'s single-
    /// branch unit-test shape.
    #[test]
    fn fold_sum_entries_single_branch_passes_through() {
        let entries = vec![entry(None, Some(42))];
        let sum = fold_sum_entries(&entries).expect("single branch should fold cleanly");
        assert_eq!(sum, 42);
    }

    /// Multi-branch fold sums all the `Some` values. `None` entries
    /// (verifier emitted `None` for a queried-but-absent branch)
    /// contribute 0, matching the count helper's three-valued
    /// semantics.
    #[test]
    fn fold_sum_entries_multi_branch_with_absent_branches() {
        let entries = vec![
            entry(Some(vec![1]), Some(100)),
            entry(Some(vec![2]), None), // absent branch → contributes 0
            entry(Some(vec![3]), Some(50)),
        ];
        let sum = fold_sum_entries(&entries).expect("absent branches must contribute 0");
        assert_eq!(sum, 150);
    }

    /// Two branches summing past `i64::MAX` fold to the whole 128-bit
    /// total, the width a sum is kept in from protocol version 15.
    #[test]
    fn fold_sum_entries_past_64_bits() {
        let entries = vec![
            entry(Some(vec![1]), Some(i128::from(i64::MAX))),
            entry(Some(vec![2]), Some(i128::from(i64::MAX))),
            entry(Some(vec![3]), Some(i128::from(i64::MAX))),
        ];
        let sum = fold_sum_entries(&entries).expect("the fold fits 128 bits");
        assert_eq!(sum, 3 * i128::from(i64::MAX));
    }

    /// Positive overflow: two branches summing to `> i128::MAX` must
    /// surface as an `UnusableVerifiedResult`. Pre-fix this would panic in
    /// debug or wrap in release (`.sum::<i64>()`) — both unsafe in
    /// a verifier context. Regression: lock the explicit-error
    /// behavior.
    #[test]
    fn fold_sum_entries_positive_overflow_returns_error() {
        let entries = vec![
            entry(Some(vec![1]), Some(i128::MAX)),
            entry(Some(vec![2]), Some(1)),
        ];
        let err = fold_sum_entries(&entries)
            .expect_err("positive overflow must surface as UnusableVerifiedResult, not panic/wrap");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("i128 overflow") && msg.contains("DocumentSplitSums"),
            "error must name the overflow + hint at DocumentSplitSums; got {msg}"
        );
    }

    /// Symmetric negative-overflow guard: two branches summing to
    /// `< i128::MIN` must surface as an `UnusableVerifiedResult`. `checked_add`
    /// reports both directions; we pin both so a future switch to
    /// `saturating_*` can't silently regress only one direction.
    #[test]
    fn fold_sum_entries_negative_overflow_returns_error() {
        let entries = vec![
            entry(Some(vec![1]), Some(i128::MIN)),
            entry(Some(vec![2]), Some(-1)),
        ];
        let err = fold_sum_entries(&entries)
            .expect_err("negative overflow must surface as UnusableVerifiedResult");
        let msg = format!("{err:?}");
        assert!(msg.contains("i128 overflow"));
    }

    /// Empty fold: zero entries → zero sum. Pre-empts a regression
    /// where an empty-branch optimization would return `None` and
    /// FromProof callers would surface "no proof" errors instead
    /// of "verified zero".
    #[test]
    fn fold_sum_entries_empty_returns_zero() {
        let sum = fold_sum_entries(&[]).expect("empty fold must succeed");
        assert_eq!(sum, 0);
    }

    /// The folded entries are verified, so every honest node's answer overflows alike: the
    /// overflow is the query's to change, never a fault the SDK retries on another node and
    /// bans the answering node for.
    #[test]
    fn should_report_an_overflowing_sum_as_an_unusable_verified_result() {
        for entries in [
            [
                entry(Some(vec![1]), Some(i128::MAX)),
                entry(Some(vec![2]), Some(1)),
            ],
            [
                entry(Some(vec![1]), Some(i128::MIN)),
                entry(Some(vec![2]), Some(-1)),
            ],
        ] {
            let error = fold_sum_entries(&entries).expect_err("the fold overflows");
            assert!(
                matches!(
                    error,
                    drive_proof_verifier::Error::UnusableVerifiedResult { .. }
                ),
                "{error:?}"
            );
        }
    }
}
