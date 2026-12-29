//! How much work the indexes are that a change to documents may have to write to, by what the
//! contract says and the values that a document comes with.

use super::expiration::pricing::{document_type_weighted_index_levels, weighted_levels};
use super::index_level_tree_types::{is_carried, level_reaches_entry_by};
use super::preallocation_bindings_targeting;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::{
    indexes_a_random_property, DocumentPropertyReferenceTarget, DocumentTypeRef, Index, IndexLevel,
    PropertyReference, ReferenceHolder,
};
use dpp::data_contract::DataContract;
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The values that somebody sent for a document, or none if the transition does not have them.
pub type SentValues<'a> = Option<&'a BTreeMap<String, Value>>;

/// How many values a document has in a list. Nothing if there is no such list, or none that is known.
pub(super) fn count_at(data: SentValues, path: &str) -> Option<u64> {
    match data?.get_optional_at_path(path) {
        Ok(Some(Value::Array(values))) => Some(values.len() as u64),
        _ => None,
    }
}

/// Whether the document may have a value for this property when it is written, or get one from a draw.
/// Only what the block does not fill in itself can be told to be absent.
fn may_carry(document_type: DocumentTypeRef, data: SentValues, property: &str) -> bool {
    let Some(data) = data else {
        return true;
    };
    let is_generated = || {
        let property = document_type.flattened_properties().get(property);
        property.is_some_and(|property| property.generated_from.is_some())
    };
    let derived = document_type.derived_index_properties();
    is_carried(data.get(property), document_type, property)
        || derived.contains_key(property)
        || is_generated()
}

/// Whether the document may have entries in an index that leaves out what lacks one of these properties.
pub(super) fn may_take_part(
    document_type: DocumentTypeRef,
    data: SentValues,
    needed: &[String],
) -> bool {
    let mut needed = needed.iter();
    needed.all(|property| may_carry(document_type, data, property))
}

/// Whether the document may have an entry at this level or below it.
pub(super) fn may_reach(
    document_type: DocumentTypeRef,
    data: SentValues,
    level: &IndexLevel,
) -> bool {
    let mut carries = |property: &str| Ok(may_carry(document_type, data, property));
    level_reaches_entry_by(level, &mut carries).unwrap_or(true)
}

/// The index levels that a change may have to write and to remove, in the indexes of all documents
/// that it touches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexLevels {
    /// Those that come.
    pub written: u64,
    /// Those of them that rank what is below.
    pub ranked: u64,
    /// Those that go.
    pub removed: u64,
}

/// So many of the levels of an index, in each window and for each value of a list. There are none if the
/// index leaves the document out.
fn repeated(
    index: &Index,
    document_type: DocumentTypeRef,
    data: SentValues,
    is_meant: impl Fn(usize) -> bool,
) -> u64 {
    if !may_take_part(document_type, data, &index.skip_if_absent_properties) {
        return 0;
    }
    let list = index.indexed_array_fan_out(document_type.flattened_properties());
    let count = index.indexed_array.as_deref();
    let count = count.and_then(|path| count_at(data, path));
    let places = (0..index.properties.len()).filter(|place| is_meant(*place));
    let levels = places.map(|place| match list {
        Some((above, most)) if place >= above => {
            let most = u64::from(most);
            count.map_or(most, |count| count.min(most)).max(1)
        }
        _ => 1,
    });
    let levels = levels.fold(0, u64::saturating_add);
    levels.saturating_mul(index.windows_per_document())
}

/// The levels of a document in the indexes of its own type.
pub fn own_levels(document_type: DocumentTypeRef, data: SentValues) -> u64 {
    let indexes = document_type.indexes().values();
    let levels = indexes.map(|index| repeated(index, document_type, data, |_| true));
    levels.fold(0, u64::saturating_add)
}

/// Those of them that are in an index with a value which is drawn at random, whatever the draw writes later.
/// The document gets none of these before the draw.
pub fn drawn_levels(document_type: DocumentTypeRef, data: SentValues) -> u64 {
    let indexes = document_type.indexes().values();
    let drawn = indexes.filter(|index| indexes_a_random_property(document_type, index));
    let levels = drawn.map(|index| repeated(index, document_type, data, |_| true));
    levels.fold(0, u64::saturating_add)
}

/// Those levels of an index that rank what is below them.
fn ranked_levels(index: &Index, document_type: DocumentTypeRef, data: SentValues) -> u64 {
    if !index.declares_any_ranking() {
        return 0;
    }
    let last = index.properties.len().checked_sub(1);
    let last = last.filter(|_| index.ranks_its_last_property());
    let places = index.at_level_positions(index.ranked_at_levels());
    let places: BTreeSet<_> = places.chain(last).collect();
    repeated(index, document_type, data, |place| places.contains(&place))
}

fn own_ranked_levels(document_type: DocumentTypeRef, data: SentValues) -> u64 {
    let indexes = document_type.indexes().values();
    let levels = indexes.map(|index| ranked_levels(index, document_type, data));
    levels.fold(0, u64::saturating_add)
}

/// The types of the documents that a new one of this type may consume, and how many of each: one for
/// each value of a reference that does.
fn consumed_by<'a>(
    contract: &'a DataContract,
    document_type: DocumentTypeRef,
    data: SentValues,
) -> Vec<(DocumentTypeRef<'a>, u64)> {
    let mut all = Vec::new();
    for (holder, reference) in document_type.reference_declarations() {
        let values = values_of(holder, &reference, data);
        let leaves = reference.target().map(|target| target.leaves());
        for leaf in leaves.into_iter().flatten() {
            let consumed = match leaf {
                DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                    document_type_name,
                    lookup,
                    ..
                } if lookup.consume => contract.document_type_optional_for_name(document_type_name),
                _ => None,
            };
            all.extend(consumed.map(|consumed| (consumed, values)));
        }
    }
    all
}

/// The levels of all these documents.
fn consumed_levels(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    data: SentValues,
) -> u64 {
    let consumed = consumed_by(contract, document_type, data).into_iter();
    let levels = consumed.map(|(consumed, documents)| {
        documents.saturating_mul(document_type_weighted_index_levels(consumed))
    });
    levels.fold(0, u64::saturating_add)
}

/// How many values of a document a reference is about: as many as its list has, or one.
pub fn values_of(holder: ReferenceHolder, reference: &PropertyReference, data: SentValues) -> u64 {
    let PropertyReference::Elements { max_items, .. } = reference else {
        return 1;
    };
    let most = u64::from(*max_items);
    let count = match holder {
        ReferenceHolder::Property(path) => count_at(data, path),
        ReferenceHolder::Owner | ReferenceHolder::Creator => None,
    };
    count.map_or(most, |count| count.min(most))
}

impl IndexLevels {
    /// The levels of a new document of this type: its own, those that a type preallocates which
    /// refers to it, and those of the documents that it consumes. The draw of a value writes the indexes
    /// that have one, in the next block, which has a time of its own for that.
    pub fn of_new_document(
        contract: &DataContract,
        document_type: DocumentTypeRef,
        data: SentValues,
    ) -> Self {
        let now = document_type.indexes().values();
        let now = now.filter(|index| !indexes_a_random_property(document_type, index));
        let (mut written, mut ranked) = (0_u64, 0_u64);
        for index in now {
            written = written.saturating_add(repeated(index, document_type, data, |_| true));
            ranked = ranked.saturating_add(ranked_levels(index, document_type, data));
        }
        for (of, index, _) in preallocation_bindings_targeting(contract, document_type) {
            written = written.saturating_add(weighted_levels(index, of));
            ranked = ranked.saturating_add(ranked_levels(index, of, None));
        }
        Self {
            written,
            ranked,
            removed: consumed_levels(contract, document_type, data),
        }
    }

    /// The levels of a document that goes.
    pub fn of_removed_document(document_type: DocumentTypeRef) -> Self {
        Self {
            written: 0,
            ranked: 0,
            removed: document_type_weighted_index_levels(document_type),
        }
    }

    /// The levels of a document that changes to these values. All of them may be new. Those that it had
    /// are in no transition, so all that its type allows may go.
    pub fn of_changed_document(document_type: DocumentTypeRef, data: SentValues) -> Self {
        Self {
            written: own_levels(document_type, data),
            ranked: own_ranked_levels(document_type, data),
            removed: document_type_weighted_index_levels(document_type),
        }
    }
}
