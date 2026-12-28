//! How much work the indexes are that a change to documents may have to write to, by what the
//! contract says alone.

use super::expiration::pricing::{document_type_weighted_index_levels, weighted_levels};
use super::preallocation_bindings_targeting;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentTypeRef, Index, PropertyReference, ReferenceHolder,
};
use dpp::data_contract::DataContract;
use std::collections::BTreeSet;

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

/// So many of the levels of an index, in each window and for each value of a list. `counts` tells how
/// many values the document has in one, if that is known.
fn repeated(
    index: &Index,
    document_type: DocumentTypeRef,
    counts: impl Fn(&str) -> Option<u64>,
    is_meant: impl Fn(usize) -> bool,
) -> u64 {
    let list = index.indexed_array_fan_out(document_type.flattened_properties());
    let count = index.indexed_array.as_deref().and_then(counts);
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

/// The levels of a document that has so many values in its lists.
fn own_levels(document_type: DocumentTypeRef, counts: impl Fn(&str) -> Option<u64>) -> u64 {
    let indexes = document_type.indexes().values();
    let levels = indexes.map(|index| repeated(index, document_type, &counts, |_| true));
    levels.fold(0, u64::saturating_add)
}

/// Those levels of an index that rank what is below them.
fn ranked_levels(
    index: &Index,
    document_type: DocumentTypeRef,
    counts: impl Fn(&str) -> Option<u64>,
) -> u64 {
    if !index.declares_any_ranking() {
        return 0;
    }
    let last = index.properties.len().checked_sub(1);
    let last = last.filter(|_| index.ranks_its_last_property());
    let places = index.at_level_positions(index.ranked_at_levels());
    let places: BTreeSet<_> = places.chain(last).collect();
    repeated(index, document_type, counts, |place| {
        places.contains(&place)
    })
}

fn own_ranked_levels(document_type: DocumentTypeRef, counts: impl Fn(&str) -> Option<u64>) -> u64 {
    let indexes = document_type.indexes().values();
    let levels = indexes.map(|index| ranked_levels(index, document_type, &counts));
    levels.fold(0, u64::saturating_add)
}

/// The types of the documents that a new one of this type may consume, and how many of each: one for
/// each value of a reference that does.
fn consumed_by<'a>(
    contract: &'a DataContract,
    document_type: DocumentTypeRef,
    counts: impl Fn(&str) -> Option<u64>,
) -> Vec<(DocumentTypeRef<'a>, u64)> {
    let mut all = Vec::new();
    for (holder, reference) in document_type.reference_declarations() {
        let values = values_of(holder, &reference, &counts);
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
    counts: impl Fn(&str) -> Option<u64>,
) -> u64 {
    let consumed = consumed_by(contract, document_type, counts).into_iter();
    let levels = consumed.map(|(consumed, documents)| {
        documents.saturating_mul(document_type_weighted_index_levels(consumed))
    });
    levels.fold(0, u64::saturating_add)
}

/// How many values of a document a reference is about: as many as its list has, or one.
pub fn values_of(
    holder: ReferenceHolder,
    reference: &PropertyReference,
    counts: impl Fn(&str) -> Option<u64>,
) -> u64 {
    let PropertyReference::Elements { max_items, .. } = reference else {
        return 1;
    };
    let most = u64::from(*max_items);
    let count = match holder {
        ReferenceHolder::Property(path) => counts(path),
        ReferenceHolder::Owner | ReferenceHolder::Creator => None,
    };
    count.map_or(most, |count| count.min(most))
}

impl IndexLevels {
    /// The levels of a new document of this type: its own, those that a type preallocates which
    /// refers to it, and those of the documents that it consumes. `counts` tells how many values it
    /// has in a list, by the path of the property, if that is known.
    pub fn of_new_document(
        contract: &DataContract,
        document_type: DocumentTypeRef,
        counts: impl Fn(&str) -> Option<u64>,
    ) -> Self {
        let own = own_levels(document_type, &counts);
        let mut ranked = own_ranked_levels(document_type, &counts);
        let mut written = own;
        for (of, index, _) in preallocation_bindings_targeting(contract, document_type) {
            written = written.saturating_add(weighted_levels(index, of));
            ranked = ranked.saturating_add(ranked_levels(index, of, |_| None));
        }
        Self {
            written,
            ranked,
            removed: consumed_levels(contract, document_type, counts),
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

    /// The levels of a document that changes. All its values may be new. `counts` tells how many it
    /// has afterwards, as for a new one. How many it had is in no transition.
    pub fn of_changed_document(
        document_type: DocumentTypeRef,
        counts: impl Fn(&str) -> Option<u64>,
    ) -> Self {
        Self {
            written: own_levels(document_type, &counts),
            ranked: own_ranked_levels(document_type, &counts),
            removed: document_type_weighted_index_levels(document_type),
        }
    }
}
