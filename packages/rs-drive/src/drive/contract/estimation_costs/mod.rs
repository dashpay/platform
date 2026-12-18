/// The estimated costs for a contract insert
mod add_estimation_costs_for_contract_insertion;
/// The estimated fee of fetching a stored contract of the most it takes
mod estimated_contract_fetch_cost;

use crate::drive::document::ranked_index_tree_type::{
    non_indexed_mirror_tree_type, ranked_axes_for_index_level_info, ranked_property_name_tree_type,
};
use grovedb::EstimatedSumTrees::{NoSumTrees, SomeSumTrees};
use grovedb::TreeType;

/// Per-tree-type weight tally used by contract-scoped estimation paths.
///
/// Mirrors every `TreeType` variant the contract apply / update paths
/// can write at a doctype's children layer: the primary-key tree (`[0]`)
/// plus each top-level index's terminator tree. Lives one module level
/// above the individual estimation entrypoints (`add_estimation_costs_*`)
/// so future estimation surfaces (delete / update) can reuse the tally
/// without duplicating the saturating-add bookkeeping and the
/// `to_estimated_sum_trees()` zero-detection logic.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct TreeTypeWeights {
    pub(super) normal: u8,
    pub(super) count: u8,
    pub(super) provable_count: u8,
    pub(super) sum: u8,
    pub(super) big_sum: u8,
    pub(super) provable_sum: u8,
    pub(super) count_sum: u8,
    pub(super) provable_count_sum: u8,
    pub(super) provable_count_provable_sum: u8,
}

impl TreeTypeWeights {
    pub(super) fn tally(&mut self, tree_type: TreeType) {
        match tree_type {
            TreeType::NormalTree => self.normal = self.normal.saturating_add(1),
            TreeType::CountTree => self.count = self.count.saturating_add(1),
            TreeType::ProvableCountTree => {
                self.provable_count = self.provable_count.saturating_add(1)
            }
            TreeType::SumTree => self.sum = self.sum.saturating_add(1),
            TreeType::BigSumTree => self.big_sum = self.big_sum.saturating_add(1),
            TreeType::ProvableSumTree => self.provable_sum = self.provable_sum.saturating_add(1),
            TreeType::CountSumTree => self.count_sum = self.count_sum.saturating_add(1),
            TreeType::ProvableCountSumTree => {
                self.provable_count_sum = self.provable_count_sum.saturating_add(1)
            }
            TreeType::ProvableCountProvableSumTree => {
                self.provable_count_provable_sum =
                    self.provable_count_provable_sum.saturating_add(1)
            }
            // Ranked (indexed) index trees — grovedb PR 657. `EstimatedSumTrees`
            // has no indexed weight slots, so each one is tallied under its
            // non-indexed mirror. Byte-accurate for the per-node aggregate
            // cost (an indexed primary reuses its mirror's node shape); the
            // extra ~1 + 33*axes bytes an indexed *element* carries for its
            // secondary root keys / axis TLV are not captured by any weight
            // slot and are a known underestimate. See
            // `estimated_sum_trees_for_value_tree_type` for the same note.
            TreeType::ProvableCountIndexedTree
            | TreeType::ProvableSumIndexedTree
            | TreeType::ProvableCountProvableSumIndexedTree => {
                self.tally(non_indexed_mirror_tree_type(tree_type))
            }
            // Other tree variants (e.g. CommitmentTree) don't appear at
            // the doctype's children layer — they're shielded-pool-only.
            // Bucket them with `normal` (zero per-node aggregate cost) so
            // the tally stays exhaustive.
            _ => self.normal = self.normal.saturating_add(1),
        }
    }

    /// Convert the tally into an [`grovedb::EstimatedSumTrees`]. Returns
    /// `NoSumTrees` only when every aggregate-bearing tally is zero
    /// (preserving the existing v0/v1-output contract for purely-normal
    /// doctypes — see the regression test in the v1 module).
    pub(super) fn to_estimated_sum_trees(self) -> grovedb::EstimatedSumTrees {
        let any_aggregate = self.count
            | self.provable_count
            | self.sum
            | self.big_sum
            | self.provable_sum
            | self.count_sum
            | self.provable_count_sum
            | self.provable_count_provable_sum;
        if any_aggregate == 0 {
            NoSumTrees
        } else {
            SomeSumTrees {
                sum_trees_weight: self.sum,
                big_sum_trees_weight: self.big_sum,
                count_trees_weight: self.count,
                count_sum_trees_weight: self.count_sum,
                non_sum_trees_weight: self.normal,
                provable_sum_trees_weight: self.provable_sum,
                provable_count_trees_weight: self.provable_count,
                provable_count_sum_trees_weight: self.provable_count_sum,
                provable_count_provable_sum_trees_weight: self.provable_count_provable_sum,
                provable_count_provable_big_sum_trees_weight: 0,
                count_big_sum_trees_weight: 0,
                provable_big_sum_trees_weight: 0,
            }
        }
    }
}

/// Derive the property-name tree type of a top-level index from its
/// terminator's flags. Mirror of the selection in
/// `add_indices_for_index_level_for_contract_operations` — when the
/// terminator opts into a range axis (`range_countable` or
/// `range_summable`) the property-name level gets a `Provable*` tree;
/// otherwise it gets the root-only-aggregate variant. The combinations
/// follow the same matrix the document-storage primary-key dispatcher
/// uses, see
/// [`crate::drive::document::primary_key_tree_type::DocumentTypePrimaryKeyTreeType::primary_key_tree_type`].
///
/// A terminator that additionally declares a meta-schema-v3 `ranked*` axis
/// gets the indexed mirror of whatever the table above picks — see
/// [`crate::drive::document::ranked_index_tree_type`]. Estimation is the only
/// consumer here, so a ranked index that somehow violates the
/// `ranked ⇒ range` invariant degrades to the unranked estimate rather than
/// aborting the fee calculation; the write path resolves the same pair through
/// `property_name_tree_type_and_ranked_axes` and *does* fail closed there.
pub(super) fn property_name_tree_type_from_flags(
    info: &dpp::data_contract::document_type::IndexLevelTypeInfo,
) -> TreeType {
    let summable = info.summable.is_some();
    let countable = info.countable.is_countable();
    let base = match (
        info.range_summable,
        info.range_countable,
        summable,
        countable,
    ) {
        (true, true, _, _) => TreeType::ProvableCountProvableSumTree,
        (true, false, _, _) => TreeType::ProvableSumTree,
        (false, true, _, _) => TreeType::ProvableCountTree,
        (false, false, true, true) => TreeType::CountSumTree,
        (false, false, true, false) => TreeType::SumTree,
        (false, false, false, true) => TreeType::CountTree,
        (false, false, false, false) => TreeType::NormalTree,
    };
    let ranked_axes = ranked_axes_for_index_level_info(Some(info));
    ranked_property_name_tree_type(base, &ranked_axes).unwrap_or(base)
}
