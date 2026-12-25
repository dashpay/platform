//! Where the total an [`AggregateRead`] reads is kept, and what the document
//! being written adds to it. Registration checks with these that a tree keeps
//! every total a rule reads; consensus builds its reads with them.

use super::{AggregateBinding, AggregateKind, AggregateRead};
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::index::Index;
use crate::data_contract::document_type::methods::DocumentTypeV0Methods;
use crate::data_contract::document_type::{DocumentPropertyType, DocumentTypeRef};
use crate::document::property_names::OWNER_ID;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

impl AggregateRead {
    /// Whether `counted`, the type the read totals, keeps the total over all
    /// of its documents: `documentsCountable` for a `countOf`, and
    /// `documentsSummable` naming the property for a `sumOf`. Only a read
    /// with an empty filter reads it.
    pub fn whole_type_kept(&self, counted: DocumentTypeRef) -> bool {
        match &self.kind {
            AggregateKind::Count => counted.documents_countable(),
            AggregateKind::Sum { property } => {
                counted.documents_summable() == Some(property.as_str())
            }
        }
    }

    /// The index of `counted`, the type the read totals, whose trees keep the
    /// total of the documents matching the filter: the first in name order
    /// whose properties are exactly the filter's keys, countable for a
    /// `countOf` and summing the property for a `sumOf`, and plain: not unique,
    /// contested, ranked, bucketed (a time or integer range) or an indexOnly
    /// index (one with a terminal, or a `summableOffCountIndex` index), whose
    /// trees keep their totals elsewhere or not at all. `None` for an
    /// empty filter, and when no index answers, which registration refuses.
    pub fn answering_index<'a>(&self, counted: &'a DocumentTypeRef) -> Option<&'a Index> {
        if self.filter.is_empty() {
            return None;
        }
        counted.indexes().values().find(|index| {
            let plain = !index.unique
                && index.contested_index.is_none()
                && !index.is_bucketed()
                && !index.is_index_only()
                && !index.declares_any_ranking();
            // For contracts registered from protocol version 16, each property
            // appears once, so equal lengths and membership cover every filter key.
            let keyed_by_filter = index.properties.len() == self.filter.len()
                && index
                    .properties
                    .iter()
                    .all(|property| self.filter.contains_key(&property.name));
            let keeps_total = match &self.kind {
                AggregateKind::Count => index.countable.is_countable(),
                AggregateKind::Sum { property } => {
                    index.summable.as_deref() == Some(property.as_str())
                }
            };
            plain && keyed_by_filter && keeps_total
        })
    }

    /// The filter's keys with the values they must take, for a document being
    /// written (or, for a rule of `deleteConstraints`, deleted) with id
    /// `document_id`, properties `data` and owner `owner_id`: each value as the
    /// key of `counted`, the type the read totals, holds it, which
    /// `counted.serialize_value_for_key` accepts. `None` when a value the
    /// document gives is missing or is one the key cannot hold: no document of
    /// `counted` can then match, and the total is 0. Registration makes every
    /// value always present and of the key's kind, but the read is built before
    /// the document's schema is validated, which refuses such a document
    /// anyway.
    ///
    /// A read matching a key by the elements of an array
    /// ([`AggregateBinding::Elements`]) has no single set of values, and gets
    /// `None` here: [`Self::filter_value_sets`] gives one set per element.
    pub fn filter_values(
        &self,
        counted: DocumentTypeRef,
        document_id: Identifier,
        data: &Value,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<(String, Value)>>, ProtocolError> {
        self.bound_values(counted, document_id, data, owner_id, None, platform_version)
    }

    /// Every set of values the filter's keys take for the document
    /// ([`Self::filter_values`]), each of which is one total kept in state, the
    /// read's total being their sum: the one set of a filter binding every key
    /// to a single value, none when no document can match it, and for a filter
    /// matching a key by the elements of an array of the document
    /// ([`AggregateBinding::Elements`]) one set per distinct element the key
    /// can hold, so none for a list the document leaves out or empties.
    /// Elements are told apart as the key's index tells them apart, by their
    /// serialized key, so a list repeating an element reads its total once.
    ///
    /// `declaring` is the type whose rule reads the total, which holds the
    /// array. A list longer than the array's `maxItems` gives no set: the
    /// read is built before the document's schema is validated, which refuses
    /// such a document, and the totals a write reads from state stay within
    /// what registration counted for the rule, one per element the array may
    /// hold (`SystemLimits::max_property_constraint_aggregates`).
    pub fn filter_value_sets(
        &self,
        declaring: DocumentTypeRef,
        counted: DocumentTypeRef,
        document_id: Identifier,
        data: &Value,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Vec<(String, Value)>>, ProtocolError> {
        let Some((key, path)) = self.filter.iter().find_map(|(key, binding)| match binding {
            AggregateBinding::Elements { path, .. } => Some((key, path)),
            _ => None,
        }) else {
            return Ok(self
                .filter_values(counted, document_id, data, owner_id, platform_version)?
                .into_iter()
                .collect());
        };
        let Ok(Some(Value::Array(elements))) = data.get_optional_value_at_path(path) else {
            return Ok(Vec::new());
        };
        let most_elements = match declaring
            .flattened_properties()
            .get(path)
            .map(|property| &property.property_type)
        {
            Some(DocumentPropertyType::TypedArray(array)) => usize::from(array.max_items),
            // Registration refuses a path naming no typed array
            _ => 0,
        };
        if elements.len() > most_elements {
            return Ok(Vec::new());
        }
        let mut seen = BTreeSet::new();
        let mut sets = Vec::new();
        for element in elements {
            // An element the key cannot hold matches no document
            let Ok(serialized) = counted.serialize_value_for_key(key, element, platform_version)
            else {
                continue;
            };
            if !seen.insert(serialized) {
                continue;
            }
            if let Some(values) = self.bound_values(
                counted,
                document_id,
                data,
                owner_id,
                Some(element),
                platform_version,
            )? {
                sets.push(values);
            }
        }
        Ok(sets)
    }

    /// [`Self::filter_values`], with `element` the value a key matched by the
    /// elements of an array takes; without one such a key matches nothing.
    fn bound_values(
        &self,
        counted: DocumentTypeRef,
        document_id: Identifier,
        data: &Value,
        owner_id: Identifier,
        element: Option<&Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<(String, Value)>>, ProtocolError> {
        let mut values = Vec::with_capacity(self.filter.len());
        for (key, binding) in &self.filter {
            let value = match binding {
                AggregateBinding::Owner => Value::Identifier(owner_id.to_buffer()),
                AggregateBinding::Id => Value::Identifier(document_id.to_buffer()),
                AggregateBinding::Integer(integer) => Value::I128(*integer),
                AggregateBinding::Property { path, .. } => {
                    match data.get_optional_value_at_path(path) {
                        Ok(Some(value)) if !value.is_null() => value.clone(),
                        _ => return Ok(None),
                    }
                }
                AggregateBinding::Elements { .. } => match element {
                    Some(element) if !element.is_null() => element.clone(),
                    _ => return Ok(None),
                },
                AggregateBinding::Constant(constant) => {
                    let identifier_key = key == OWNER_ID
                        || counted
                            .flattened_properties()
                            .get(key)
                            .is_some_and(|property| property.property_type.is_identifier());
                    if identifier_key {
                        match Identifier::from_base58_text(constant) {
                            Some(identifier) => Value::Identifier(identifier.to_buffer()),
                            None => return Ok(None),
                        }
                    } else {
                        Value::Text(constant.clone())
                    }
                }
            };
            if counted
                .serialize_value_for_key(key, &value, platform_version)
                .is_err()
            {
                return Ok(None);
            }
            values.push((key.clone(), value));
        }
        Ok(Some(values))
    }

    /// What the document with properties `data` and owner `owner_id` adds to
    /// the total the read takes over `counted` with `filter_values`
    /// ([`Self::filter_values`]): 0 unless the read totals the writer's own
    /// type and the document matches every key, then 1 for a `countOf` and its
    /// value of the property for a `sumOf`. Consensus reads the stored total
    /// before the write, then takes off what the document added as it was
    /// stored and adds what it adds as it is written; a delete adds nothing.
    pub fn contribution(
        &self,
        counted: DocumentTypeRef,
        filter_values: &[(String, Value)],
        data: &Value,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<i128, ProtocolError> {
        if !self.of_own_type {
            return Ok(0);
        }
        for (key, value) in filter_values {
            let held = if key == OWNER_ID {
                Value::Identifier(owner_id.to_buffer())
            } else {
                match data.get_optional_value_at_path(key) {
                    Ok(Some(held)) if !held.is_null() => held.clone(),
                    _ => return Ok(0),
                }
            };
            let Ok(held) = counted.serialize_value_for_key(key, &held, platform_version) else {
                return Ok(0);
            };
            if held != counted.serialize_value_for_key(key, value, platform_version)? {
                return Ok(0);
            }
        }
        match &self.kind {
            AggregateKind::Count => Ok(1),
            // A value that is no integer adds nothing: the read is built before the
            // document's schema is validated, which refuses such a document anyway
            AggregateKind::Sum { property } => match data.get_optional_value_at_path(property) {
                Ok(Some(value)) => Ok(value.to_integer::<i128>().unwrap_or(0)),
                _ => Ok(0),
            },
        }
    }
}
