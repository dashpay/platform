use crate::data_contract::document_type::property::DocumentProperty;
use indexmap::IndexMap;
use platform_value::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The top-level properties a create sets or a replace changes, as a permission decision
/// judges them: compared as the document stores them, `$`-keys left out, and a property a
/// `generatedFrom` function filled in, which the writer did not supply, left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeSet {
    /// The properties a rule granting the action must cover.
    pub fields: BTreeSet<String>,
    /// Whether the write is a replace by the document's owner changing only properties its
    /// moderation admitted (`moderatorAbilities.changeFields`), which no rule judges.
    pub moderator_fields_only: bool,
}

impl ChangeSet {
    /// What a create writing `written` sets: every top-level property it holds but `$`-keys,
    /// those a `generatedFrom` function filled in (`filled`) and those its moderation admitted
    /// (`admitted`), which a create's writer, its owner, sets as a moderator. A create always
    /// needs a rule, even one setting nothing.
    pub fn of_create(
        written: &BTreeMap<String, Value>,
        filled: &BTreeSet<String>,
        admitted: &BTreeSet<String>,
    ) -> Self {
        ChangeSet {
            fields: written
                .keys()
                .filter(|field| {
                    !field.starts_with('$')
                        && !filled.contains(*field)
                        && !admitted.contains(*field)
                })
                .cloned()
                .collect(),
            moderator_fields_only: false,
        }
    }

    /// What a replace of `stored` with `written` changes: every top-level property the document
    /// would store differently, or that one of them holds and the other does not, but `$`-keys
    /// and those a `generatedFrom` function filled in (`filled`). A property is compared as its
    /// declaration in `declared` encodes it, so an integer a `number` stores as the same float,
    /// or a byte array in either form, changes nothing, while a negative zero is stored apart
    /// from zero; one `declared` does not hold is compared by value. A transient property the replace supplies
    /// is never stored, so it always counts. Those its moderation admitted (`admitted`) are
    /// left out only when the writer owns the document (`actor_is_owner`); for anyone else no
    /// rule covers them. A replace by the owner changing nothing but admitted properties is
    /// moderation's own write ([`Self::moderator_fields_only`]).
    pub fn of_replace(
        stored: &BTreeMap<String, Value>,
        written: &BTreeMap<String, Value>,
        filled: &BTreeSet<String>,
        admitted: &BTreeSet<String>,
        actor_is_owner: bool,
        declared: &IndexMap<String, DocumentProperty>,
    ) -> Self {
        let changed: BTreeSet<String> = written
            .iter()
            .filter(|(field, value)| {
                stored
                    .get(*field)
                    .is_none_or(|stored| !stores_the_same(declared.get(*field), stored, value))
            })
            .map(|(field, _)| field)
            .chain(stored.keys().filter(|field| !written.contains_key(*field)))
            .filter(|field| !field.starts_with('$') && !filled.contains(*field))
            .cloned()
            .collect();
        if !actor_is_owner {
            return ChangeSet {
                fields: changed,
                moderator_fields_only: false,
            };
        }
        let fields: BTreeSet<String> = changed
            .iter()
            .filter(|field| !admitted.contains(*field))
            .cloned()
            .collect();
        ChangeSet {
            moderator_fields_only: fields.is_empty() && !changed.is_empty(),
            fields,
        }
    }
}

/// Whether a property declared as `property` stores `stored` and `written` the same: their
/// encodings as the document serializes them are equal. Without a declaration, or when either
/// value does not encode, they are compared by value.
fn stores_the_same(property: Option<&DocumentProperty>, stored: &Value, written: &Value) -> bool {
    let Some(property) = property else {
        return stored.equal_underlying_data(written);
    };
    let encoded = |value: &Value| {
        property
            .property_type
            .encode_value_ref_with_size(value, property.required)
    };
    match (encoded(stored), encoded(written)) {
        (Ok(stored), Ok(written)) => stored == written,
        _ => stored.equal_underlying_data(written),
    }
}
