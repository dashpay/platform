//! How much a document can leave behind that expires.

use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::{
    indexes_a_random_property, DocumentTypeRef, Index, IndexLevel,
};

/// The most trees that a new or changed document can create in windows that expire, and the most
/// entries of the queue of windows, one for each window. `counts` tells how many values it has in a
/// list, by the path of the property. What is not known counts as many as the type allows.
///
/// When the next block draws a value that one of these indexes has, it files the document anew there, at
/// worst in trees that are all new.
pub fn expiring_trees_of_document(
    document_type: DocumentTypeRef,
    counts: impl Fn(&str) -> Option<u64>,
) -> u64 {
    let levels = document_type.index_structure().sub_levels().values();
    let levels = levels.filter_map(|level| {
        let range = level.time_range()?;
        range.ttl_seconds?;
        let trees_and_entry = trees_of_window(level, &counts).saturating_add(1);
        Some(trees_and_entry.saturating_mul(range.overlap_factor()))
    });
    let is_filed_anew = |index: &Index| {
        let lifetime = index
            .time_range
            .as_ref()
            .and_then(|range| range.ttl_seconds);
        lifetime.is_some() && indexes_a_random_property(document_type, index)
    };
    // The work of a draw counts each such entry and all properties of its index, and none of these
    // makes more than two trees.
    let filed_anew = match document_type.indexes().values().any(is_filed_anew) {
        true => 2 * u64::from(document_type.random_draw_work()),
        false => 0,
    };
    levels.fold(filed_anew, u64::saturating_add)
}

/// The most trees that a document can create in one window: the window itself, the tree of the entries
/// of an index that ends there, and for each property below it the tree of its name and those of its
/// values, of which a list has several.
fn trees_of_window(level: &IndexLevel, counts: &impl Fn(&str) -> Option<u64>) -> u64 {
    let own = 1 + u64::from(level.has_index_with_type().is_some());
    level.sub_levels().iter().fold(own, |total, (name, child)| {
        let values = child.indexed_array_max_items().map_or(1, |most| {
            let most = u64::from(most);
            counts(name).map_or(most, |count| count.min(most)).max(1)
        });
        let below = trees_of_window(child, counts).saturating_mul(values);
        total.saturating_add(1).saturating_add(below)
    })
}
