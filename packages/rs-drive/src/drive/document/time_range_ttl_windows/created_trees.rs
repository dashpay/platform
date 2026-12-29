//! How much a document can leave behind that expires.

use crate::drive::document::index_levels::{count_at, may_reach, may_take_part, SentValues};
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{DocumentTypeRef, IndexLevel};

/// The most trees that a new or changed document can create in windows that expire, and the most
/// entries of the queue of windows, one for each window. What is not known counts as much as the type
/// allows.
///
/// An index that has a value drawn at random gets the document only from the next block, which draws it.
/// The creation counts what that makes.
pub fn expiring_trees_of_document(document_type: DocumentTypeRef, data: SentValues) -> u64 {
    let levels = document_type.index_structure().sub_levels().values();
    let levels = levels.filter_map(|level| {
        let range = level.time_range()?;
        range.ttl_seconds?;
        if !may_reach(document_type, data, level) {
            return None;
        }
        let trees_and_entry = trees_of_window(level, document_type, data).saturating_add(1);
        Some(trees_and_entry.saturating_mul(range.overlap_factor()))
    });
    levels.fold(0, u64::saturating_add)
}

/// The most trees that a document can create in one window: the window itself, the tree of the entries
/// of an index that ends there, and for each property below it the tree of its name and those of its
/// values, of which a list has several.
fn trees_of_window(level: &IndexLevel, document_type: DocumentTypeRef, data: SentValues) -> u64 {
    let ends_here = level
        .has_index_with_type()
        .is_some_and(|index| may_take_part(document_type, data, &index.skip_if_absent_properties));
    let own = 1 + u64::from(ends_here);
    let below = level.sub_levels().iter();
    let below = below.filter(|(_, child)| may_reach(document_type, data, child));
    below.fold(own, |total, (name, child)| {
        let values = child.indexed_array_max_items().map_or(1, |most| {
            let most = u64::from(most);
            count_at(data, name)
                .map_or(most, |count| count.min(most))
                .max(1)
        });
        let below = trees_of_window(child, document_type, data).saturating_mul(values);
        total.saturating_add(1).saturating_add(below)
    })
}
