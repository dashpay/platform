use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::property::DocumentProperty;
use crate::data_contract::document_type::DocumentTypeRef;
use indexmap::IndexMap;
use platform_value::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The top-level properties a create sets or a replace changes, as a permission decision
/// judges them: compared as the document stores them, `$`-keys left out, and the properties
/// whose value the writer does not choose left out: a top-level `generatedFrom` property,
/// whether the write sends it or not, and any other property the platform filled in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeSet {
    /// The properties a rule granting the action must cover.
    pub fields: BTreeSet<String>,
    /// Whether the write is a replace by the document's owner changing only properties its
    /// moderation admitted (`moderatorAbilities.changeFields`), which no rule judges.
    pub moderator_fields_only: bool,
}

impl ChangeSet {
    /// The properties of `document_type` a change set leaves out whatever a write sends: every
    /// top-level property it declares `generatedFrom` on. A value a write sends for one must be
    /// the one its function generates, so the writer does not choose it. A nested generated
    /// property is not among them: registration keeps its params inside the same top-level
    /// object, whose change a rule must cover anyway. A caller adds to these the properties the
    /// platform filled in for this write, which the type does not tell.
    pub fn generated_exclusions(document_type: DocumentTypeRef<'_>) -> BTreeSet<String> {
        document_type
            .generated_from_fields()
            .iter()
            .map(|(path, _)| path)
            .filter(|path| !path.contains('.'))
            .cloned()
            .collect()
    }

    /// What a create writing `written` sets: every top-level property it holds but `$`-keys,
    /// those whose value the writer does not choose (`filled`: the type's top-level
    /// `generatedFrom` properties and any other the platform filled in) and those its
    /// moderation admitted (`admitted`), which a create's writer, its owner, sets as a
    /// moderator. A create always needs a rule, even one setting nothing.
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

    /// What a replace of `stored` with `written` changes ([`Self::stored_changes`]), as the
    /// decision judges it ([`Self::of_stored_changes`]).
    pub fn of_replace(
        stored: &BTreeMap<String, Value>,
        written: &BTreeMap<String, Value>,
        filled: &BTreeSet<String>,
        admitted: &BTreeSet<String>,
        actor_is_owner: bool,
        declared: &IndexMap<String, DocumentProperty>,
    ) -> Self {
        Self::of_stored_changes(
            &Self::stored_changes(stored, written, declared),
            filled,
            admitted,
            actor_is_owner,
        )
    }

    /// The top-level properties a replace of `stored` with `written` changes, `$`-keys left
    /// out: every one the document would store differently, or that one of them holds and the
    /// other does not. A property is compared as its declaration in `declared` encodes it, so an
    /// integer a `number` stores as the same float, or a byte array in either form, changes
    /// nothing, while a negative zero is stored apart from zero; one `declared` does not hold is
    /// compared by value. A transient property the replace supplies is never stored, so it
    /// always counts. Each property is encoded once here, so a caller that needs the changes
    /// for more than one judgement computes them once.
    pub fn stored_changes(
        stored: &BTreeMap<String, Value>,
        written: &BTreeMap<String, Value>,
        declared: &IndexMap<String, DocumentProperty>,
    ) -> BTreeSet<String> {
        written
            .iter()
            .filter(|(field, value)| {
                stored
                    .get(*field)
                    .is_none_or(|stored| !stores_the_same(declared.get(*field), stored, value))
            })
            .map(|(field, _)| field)
            .chain(stored.keys().filter(|field| !written.contains_key(*field)))
            .filter(|field| !field.starts_with('$'))
            .cloned()
            .collect()
    }

    /// What a replace changing `changed` ([`Self::stored_changes`]) changes as the decision
    /// judges it: every property of `changed` but those whose value the writer does not choose
    /// (`filled`: the type's top-level `generatedFrom` properties and any other the platform
    /// filled in). Those its moderation admitted (`admitted`) are left out only when the writer
    /// owns the document (`actor_is_owner`); for anyone else no rule covers them. A replace by
    /// the owner changing nothing but admitted properties is moderation's own write
    /// ([`Self::moderator_fields_only`]).
    pub fn of_stored_changes(
        changed: &BTreeSet<String>,
        filled: &BTreeSet<String>,
        admitted: &BTreeSet<String>,
        actor_is_owner: bool,
    ) -> Self {
        let changed: BTreeSet<String> = changed
            .iter()
            .filter(|field| !filled.contains(*field))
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
