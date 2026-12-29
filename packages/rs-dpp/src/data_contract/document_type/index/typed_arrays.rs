//! The typed arrays an index names (protocol version 14): an index keys a
//! document once by each distinct element of the one typed array it may name.

use crate::data_contract::document_type::property::array::TypedArrayProperty;
use crate::data_contract::document_type::{typed_array_property, DocumentProperty, Index};
use indexmap::IndexMap;

impl Index {
    /// The typed array properties this index names, each with its position,
    /// among the document type's `flattened_properties`. The document type
    /// parser admits at most one per index, so on a parsed document type this
    /// yields at most one; the parser reads a second to refuse it.
    pub fn typed_arrays<'a>(
        &'a self,
        flattened_properties: &'a IndexMap<String, DocumentProperty>,
    ) -> impl Iterator<Item = (usize, &'a str, &'a TypedArrayProperty)> + 'a {
        self.properties
            .iter()
            .enumerate()
            .filter_map(move |(position, property)| {
                typed_array_property(flattened_properties, &property.name)
                    .map(|typed_array| (position, property.name.as_str(), typed_array))
            })
    }

    /// Where the typed array this index keys its documents by
    /// ([`Index::indexed_array`], stamped by the parser on every parse) sits
    /// in the index, and its `maxItems`: the levels from that position on
    /// fan a document out over at most that many elements.
    pub fn indexed_array_fan_out(
        &self,
        flattened_properties: &IndexMap<String, DocumentProperty>,
    ) -> Option<(usize, u16)> {
        let array = self.indexed_array.as_deref()?;
        let position = self
            .properties
            .iter()
            .position(|property| property.name == array)?;
        typed_array_property(flattened_properties, array)
            .map(|typed_array| (position, typed_array.max_items))
    }

    /// The most levels one document writes in this index: one for each property, and those from the
    /// typed array on once for each of its elements, in each window that holds the document.
    pub fn levels_per_document(
        &self,
        flattened_properties: &IndexMap<String, DocumentProperty>,
    ) -> u64 {
        let properties = self.properties.len() as u64;
        let levels = match self.indexed_array_fan_out(flattened_properties) {
            Some((position, max_items)) => {
                let above = position as u64;
                above.saturating_add(
                    properties
                        .saturating_sub(above)
                        .saturating_mul(u64::from(max_items.max(1))),
                )
            }
            None => properties,
        };
        levels.saturating_mul(self.windows_per_document())
    }

    /// The most entries one document writes in this index: one, times its windows, times the
    /// `maxItems` of the typed array it keys its documents by.
    pub fn entries_per_document(
        &self,
        flattened_properties: &IndexMap<String, DocumentProperty>,
    ) -> u64 {
        let elements = self
            .indexed_array_fan_out(flattened_properties)
            .map_or(1, |(_, max_items)| u64::from(max_items).max(1));
        self.windows_per_document().saturating_mul(elements)
    }
}
