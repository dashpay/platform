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

/// The index levels that a change may have to write and to remove, in the indexes of all documents
/// that it touches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexLevels {
    /// Those that come.
    pub written: u64,
    /// Those that go.
    pub removed: u64,
}

/// The levels of a document that has so many values in its lists.
fn own_levels(document_type: DocumentTypeRef, counts: impl Fn(&str) -> Option<u64>) -> u64 {
    let levels = |index: &Index| {
        let list = index.indexed_array_fan_out(document_type.flattened_properties());
        let count = index.indexed_array.as_deref().and_then(&counts);
        let (Some((above, most)), Some(count)) = (list, count) else {
            return weighted_levels(index, document_type);
        };
        let below = (index.properties.len() - above) as u64;
        let entries = count.min(most.into()).max(1);
        let levels = (above as u64).saturating_add(below.saturating_mul(entries));
        levels.saturating_mul(index.windows_per_document())
    };
    let indexes = document_type.indexes().values();
    indexes.map(levels).fold(0, u64::saturating_add)
}

/// The types of the documents that a new one of this type may consume, and how many of each: one for
/// each value of a reference that does.
pub fn consumed_by<'a>(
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
        let preallocated = preallocation_bindings_targeting(contract, document_type)
            .map(|(referring_type, index, _)| weighted_levels(index, referring_type));
        Self {
            written: preallocated.fold(own, u64::saturating_add),
            removed: consumed_levels(contract, document_type, counts),
        }
    }

    /// The levels of a document that goes.
    pub fn of_removed_document(document_type: DocumentTypeRef) -> Self {
        Self {
            written: 0,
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
            written: own_levels(document_type, counts),
            removed: document_type_weighted_index_levels(document_type),
        }
    }
}
