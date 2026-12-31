//! Whether what a document type's definition declares, or a contract's `$defs`, may become what
//! another declares: the comparison `validate_schema_compatibility` 2 makes of the schemas the
//! two write back to, made of the definitions.
//!
//! The schema comparison lists the differences between two schemas as the operations of a JSON
//! patch (a value added, removed or replaced, at a path) and asks a table of keywords whether
//! each is allowed. Here each keyword of the grammar has its rule written out, in the order the
//! grammar declares it, and reads its typed value:
//!
//! * a keyword that may not be added, removed or changed ([`Comparison::frozen`]): most of them;
//! * a bound that may be removed, and changed only to admit more ([`Comparison::bound`]);
//! * a keyword whose value is free (`description`, `$comment`, `examples`), which has no rule;
//! * the maps of names (`properties`, `$defs`), which gain entries and lose none, each entry
//!   they keep compared as a property;
//! * the lists, compared entry by entry at the same place, as a JSON patch compares two lists:
//!   an entry that differs is a replacement, a longer list adds entries at its end and a
//!   shorter one removes them there. So a `required` list may reorder its names and gain or
//!   lose none, an `enum` may gain members at its end only, and a member put at its front
//!   replaces every member behind it.
//!
//! What the schema comparison leaves to other rules is left to them here: a document type's own
//! `required`, `indices` and `immutable`, and the `required` of every object a document type
//! holds inline, at any depth below its own properties (the parsed types are compared for
//! those). `transient` and `entryPayload` are compared as the sets of names they are read as.
//!
//! Two values are the same when they are written the same: a number is the same number when it
//! is the same kind (an integer is not the float it equals) and, for a float, the same value
//! (`0.0` is `-0.0`); a map of names is the same whatever order it is written in. A definition
//! tells those apart, so two values that differ as definitions are written, each alone, and
//! compared as written ([`written_differently`]): the one place this module writes a value.
//!
//! A refusal is the operation and the path the schema comparison gives for the keyword. Below a
//! keyword that is frozen whole (a reference, a rule, an index of costs) the schema comparison
//! names each value that differs; this names the keyword, as replaced.

use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::property::{
    Literal, Property, ValueType, ValueTypes,
};
use crate::data_contract::document_type::definition::v0::support::{Number, OrderedMap};
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinitionV0, SchemaDefinitions,
};
use crate::data_contract::document_type::schema::IncompatibleJsonSchemaOperation;
use crate::data_contract::document_type::typed_update_rule::{refuses_at, RuleSite};
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::panic::Location;

type Compared = Result<(), ProtocolError>;

/// A value added where there was none.
const ADD: &str = "add";
/// A value removed.
const REMOVE: &str = "remove";
/// A value replaced by another.
const REPLACE: &str = "replace";

/// The changes from the document type definition `old` to `new` that the schema comparison
/// refuses, in the order it reports them. `without_can_be_deleted` leaves `canBeDeleted` out,
/// as the comparison of the schemas does for the one change of it the parsed types admit.
pub(super) fn incompatible_document_type_changes(
    old: &DocumentTypeDefinitionV0,
    new: &DocumentTypeDefinitionV0,
    without_can_be_deleted: bool,
) -> Result<Vec<IncompatibleJsonSchemaOperation>, ProtocolError> {
    let mut comparison = Comparison::default();
    comparison.object(|comparison| comparison.document_type(old, new, without_can_be_deleted))?;
    Ok(comparison.refused)
}

impl SchemaDefinitions {
    /// The changes from these definitions of a contract to `new` that the schema comparison
    /// refuses, in the order it reports them: a definition is added freely and never removed
    /// (a property may still refer to it), and one both hold is compared as a property.
    pub(in crate::data_contract) fn incompatible_changes_to(
        &self,
        new: &SchemaDefinitions,
    ) -> Result<Vec<IncompatibleJsonSchemaOperation>, ProtocolError> {
        let (SchemaDefinitions::V0(old), SchemaDefinitions::V0(new)) = (self, new);
        let mut comparison = Comparison::default();
        comparison.at_keyword("$defs", |comparison| {
            comparison.members(
                Location::caller(),
                old.iter().collect(),
                new.iter().collect(),
                false,
                false,
            )
        })?;
        Ok(comparison.refused)
    }
}

/// Whether `old` and `new` are written differently. Two values that are equal are written the
/// same. Two that differ may still be: a map of names in another order, a zero of the other
/// sign. Those are written, each alone, and compared as the schema comparison compares them.
fn written_differently<T: PartialEq + Serialize>(old: &T, new: &T) -> Result<bool, ProtocolError> {
    if old == new {
        return Ok(false);
    }
    Ok(written(old)? != written(new)?)
}

/// `value`, a value of a definition, as it is written.
fn written<T: Serialize>(value: &T) -> Result<serde_json::Value, ProtocolError> {
    serde_json::to_value(value).map_err(|error| {
        ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
            "a value of a definition does not write: {error}"
        )))
    })
}

/// The members of an `enum` as they are written, each written once, to ask of many values
/// whether the list holds one written the same. A text is written as itself and as no other
/// kind of value, so the texts are looked up by name; the members of other kinds, few in any
/// `enum` a contract declares, are compared one by one.
struct WrittenMembers<'a> {
    texts: BTreeSet<&'a str>,
    others: Vec<serde_json::Value>,
}

impl<'a> WrittenMembers<'a> {
    fn of(members: &'a [Literal]) -> Result<Self, ProtocolError> {
        let mut texts = BTreeSet::new();
        let mut others = Vec::new();
        for member in members {
            match member {
                Literal::Text(text) => {
                    texts.insert(text.as_str());
                }
                member => others.push(written(member)?),
            }
        }
        Ok(Self { texts, others })
    }

    /// Whether a member is written as `value` is.
    fn hold(&self, value: &Literal) -> Result<bool, ProtocolError> {
        match value {
            Literal::Text(text) => Ok(self.texts.contains(text.as_str())),
            value => {
                let value = written(value)?;
                Ok(self.others.contains(&value))
            }
        }
    }
}

/// Whether `old` and `new` are the same number as written: of the same kind, and equal.
fn same_number(old: Number, new: Number) -> bool {
    match (old, new) {
        (Number::Unsigned(old), Number::Unsigned(new)) => old == new,
        (Number::Signed(old), Number::Signed(new)) => old == new,
        (Number::Float(old), Number::Float(new)) => old.get() == new.get(),
        _ => false,
    }
}

/// `number` as the float the schema comparison compares two bounds as.
fn as_float(number: Number) -> f64 {
    match number {
        Number::Unsigned(integer) => integer as f64,
        Number::Signed(integer) => integer.get() as f64,
        Number::Float(number) => number.get(),
    }
}

/// Whether the schema comparison strips the `required` of `property`: an object written
/// inline, reached from the document type through inline objects alone (`reached_inline`).
fn required_left_out(property: &Property, reached_inline: bool) -> bool {
    reached_inline
        && property.reference.is_none()
        && property.value_type == Some(ValueTypes::One(ValueType::Object))
}

/// A comparison under way: where it is, and what it has refused.
#[derive(Default)]
struct Comparison {
    /// The JSON pointer of the value in hand, as the schema comparison writes it.
    path: String,
    /// The changes refused so far.
    refused: Vec<IncompatibleJsonSchemaOperation>,
    /// The entries refused for being removed from each object being compared, innermost last:
    /// the schema comparison reports what an object loses after what it gains and changes.
    removed: Vec<Vec<IncompatibleJsonSchemaOperation>>,
    /// The keyword of the grammar whose value is in hand, innermost: what its rules are named
    /// by. Empty before the first.
    keyword: &'static str,
}

impl Comparison {
    /// Runs `compare` on the entry `segment` of the value in hand: a keyword, or a name.
    fn at<T>(&mut self, segment: &str, compare: impl FnOnce(&mut Self) -> T) -> T {
        let length = self.path.len();
        self.path.push('/');
        for character in segment.chars() {
            match character {
                '~' => self.path.push_str("~0"),
                '/' => self.path.push_str("~1"),
                character => self.path.push(character),
            }
        }
        let compared = compare(self);
        self.path.truncate(length);
        compared
    }

    /// Runs `compare` on the value of `keyword`, a keyword of the grammar, in the value in
    /// hand: [`Self::at`], with the rules judged there named by the keyword.
    fn at_keyword<T>(&mut self, keyword: &'static str, compare: impl FnOnce(&mut Self) -> T) -> T {
        let enclosing = mem::replace(&mut self.keyword, keyword);
        let compared = self.at(keyword, compare);
        self.keyword = enclosing;
        compared
    }

    /// Runs `compare` on the entry at `index` of the list in hand.
    fn at_index<T>(&mut self, index: usize, compare: impl FnOnce(&mut Self) -> T) -> T {
        self.at(&index.to_string(), compare)
    }

    /// Runs `compare` on the entries of the object in hand, the entries it loses reported after
    /// the others.
    fn object<T>(&mut self, compare: impl FnOnce(&mut Self) -> T) -> T {
        self.removed.push(Vec::new());
        let compared = compare(self);
        if let Some(removed) = self.removed.pop() {
            self.refused.extend(removed);
        }
        compared
    }

    fn operation(&self, name: &str) -> IncompatibleJsonSchemaOperation {
        IncompatibleJsonSchemaOperation {
            name: name.to_string(),
            path: self.path.clone(),
        }
    }

    /// Refuses the value in hand as added, replaced or removed from a list (`name`), when
    /// `refused` and the rule at `site` is in force.
    fn refuse(&mut self, site: RuleSite, name: &'static str, refused: bool) {
        self.refuse_as(site, name, name, refused)
    }

    /// [`Self::refuse`], for a rule whose line makes several refusals with one operation:
    /// `case` tells this one from the others.
    fn refuse_as(&mut self, site: RuleSite, case: &'static str, name: &str, refused: bool) {
        if refuses_at(site, self.keyword, case, refused) {
            let operation = self.operation(name);
            self.refused.push(operation);
        }
    }

    /// Refuses the entry in hand as removed from its object, when `refused` and the rule at
    /// `site` is in force.
    fn refuse_removal(&mut self, site: RuleSite, refused: bool) {
        if refuses_at(site, self.keyword, REMOVE, refused) {
            let operation = self.operation(REMOVE);
            match self.removed.last_mut() {
                Some(removed) => removed.push(operation),
                None => self.refused.push(operation),
            }
        }
    }

    // ---- the rules of a keyword ----

    /// A keyword that is neither added, removed nor changed.
    #[track_caller]
    fn frozen<T: PartialEq + Serialize>(
        &mut self,
        keyword: &'static str,
        old: &Option<T>,
        new: &Option<T>,
    ) -> Compared {
        let site = Location::caller();
        self.at_keyword(keyword, |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            comparison.refuse_removal(site, old.is_some() && new.is_none());
            let differs = match (old, new) {
                (Some(old), Some(new)) => written_differently(old, new)?,
                _ => false,
            };
            comparison.refuse(site, REPLACE, differs);
            Ok(())
        })
    }

    /// A keyword that narrows what a value may be: it is not added, may be removed, and is
    /// changed only where `admits_more` says the new value admits what the old one did and
    /// more. `same` says whether two values are written the same.
    #[track_caller]
    fn bound<T: Copy>(
        &mut self,
        keyword: &'static str,
        old: Option<T>,
        new: Option<T>,
        same: impl FnOnce(T, T) -> bool,
        admits_more: impl FnOnce(T, T) -> bool,
    ) {
        let site = Location::caller();
        self.at_keyword(keyword, |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            let narrowed = match (old, new) {
                (Some(old), Some(new)) => !same(old, new) && !admits_more(old, new),
                _ => false,
            };
            comparison.refuse(site, REPLACE, narrowed)
        })
    }

    /// A bound that is a count: changed only as `admits_more` allows.
    #[track_caller]
    fn count_bound(
        &mut self,
        keyword: &'static str,
        old: Option<u64>,
        new: Option<u64>,
        admits_more: impl FnOnce(u64, u64) -> bool,
    ) {
        self.bound(keyword, old, new, |old, new| old == new, admits_more)
    }

    /// A bound that is a number, compared as the floats the two are: changed only as
    /// `admits_more` allows. A number written another way (`3` as `3.0`) is changed, and admits
    /// no more.
    #[track_caller]
    fn number_bound(
        &mut self,
        keyword: &'static str,
        old: Option<Number>,
        new: Option<Number>,
        admits_more: impl FnOnce(f64, f64) -> bool,
    ) {
        self.bound(keyword, old, new, same_number, |old, new| {
            admits_more(as_float(old), as_float(new))
        })
    }

    /// A keyword that is not added, may be removed, and is never changed.
    #[track_caller]
    fn removable<T: PartialEq + Serialize>(
        &mut self,
        keyword: &'static str,
        old: &Option<T>,
        new: &Option<T>,
    ) -> Compared {
        let site = Location::caller();
        self.at_keyword(keyword, |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            let differs = match (old, new) {
                (Some(old), Some(new)) => written_differently(old, new)?,
                _ => false,
            };
            comparison.refuse(site, REPLACE, differs);
            Ok(())
        })
    }

    /// A list of names an object requires: neither added nor removed, and compared name by
    /// name at the same place. It gains and loses none, and a name is replaced only by one the
    /// old list held.
    #[track_caller]
    fn required_names(
        &mut self,
        keyword: &'static str,
        old: Option<&[String]>,
        new: Option<&[String]>,
    ) {
        let site = Location::caller();
        self.at_keyword(keyword, |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            comparison.refuse_removal(site, old.is_some() && new.is_none());
            if let (Some(old), Some(new)) = (old, new) {
                comparison.names(site, old, new, true)
            }
        })
    }

    /// Two lists of names, name by name at the same place: one the new list adds is refused,
    /// one it lacks is refused when `kept`, and one it replaces is refused unless the old list
    /// held the name it is replaced by.
    fn names(&mut self, site: RuleSite, old: &[String], new: &[String], kept: bool) {
        for index in 0..old.len().min(new.len()) {
            let (old_name, new_name) = (&old[index], &new[index]);
            self.at_index(index, |comparison| {
                comparison.refuse_as(
                    site,
                    "replace an entry",
                    REPLACE,
                    old_name != new_name && !old.contains(new_name),
                )
            });
        }
        for index in old.len()..new.len().max(old.len() + 1) {
            self.at_index(index, |comparison| {
                comparison.refuse_as(site, "add an entry", ADD, index < new.len())
            });
        }
        if kept {
            // Each entry the new list lacks is removed at the place the list now ends
            for index in new.len()..old.len().max(new.len() + 1) {
                self.at_index(new.len(), |comparison| {
                    comparison.refuse_as(site, "remove an entry", REMOVE, index < old.len())
                });
            }
        }
    }

    /// A list of names read as a set (`transient`, `entryPayload`): neither added nor removed,
    /// and the set of names it holds is not changed.
    #[track_caller]
    fn frozen_name_set(
        &mut self,
        keyword: &'static str,
        old: &Option<Vec<String>>,
        new: &Option<Vec<String>>,
    ) {
        let site = Location::caller();
        fn as_set(names: &[String]) -> Vec<&str> {
            let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
            names.sort_unstable();
            names.dedup();
            names
        }
        self.at_keyword(keyword, |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            comparison.refuse_removal(site, old.is_some() && new.is_none());
            let (Some(old), Some(new)) = (old, new) else {
                return;
            };
            let (old, new) = (as_set(old), as_set(new));
            for index in 0..old.len().min(new.len()) {
                comparison.at_index(index, |comparison| {
                    comparison.refuse_as(
                        site,
                        "replace an entry",
                        REPLACE,
                        old[index] != new[index],
                    )
                });
            }
            for index in old.len()..new.len().max(old.len() + 1) {
                comparison.at_index(index, |comparison| {
                    comparison.refuse_as(site, "add an entry", ADD, index < new.len())
                });
            }
            for index in new.len()..old.len().max(new.len() + 1) {
                comparison.at_index(new.len(), |comparison| {
                    comparison.refuse_as(site, "remove an entry", REMOVE, index < old.len())
                });
            }
        })
    }

    /// `dependentRequired`: not added, and may be removed. A name it holds may be removed with
    /// its list, and none is added. A list loses names, gains none, and has a name replaced
    /// only by one it held.
    #[track_caller]
    fn dependent_required(
        &mut self,
        old: &Option<OrderedMap<Vec<String>>>,
        new: &Option<OrderedMap<Vec<String>>>,
    ) {
        let site = Location::caller();
        self.at_keyword("dependentRequired", |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            let (Some(old), Some(new)) = (old, new) else {
                return;
            };
            for (name, new_names) in new.iter() {
                comparison.at(name, |comparison| {
                    let old_names = old.get(name);
                    comparison.refuse_as(site, "add a name", ADD, old_names.is_none());
                    if let Some(old_names) = old_names {
                        comparison.names(site, old_names, new_names, false)
                    }
                })
            }
        })
    }

    /// `enum`: not added, and may be removed. It is compared member by member at the same
    /// place: it gains members at its end and loses none, a member is replaced only by one the
    /// old list held, and a member that is a list or a group of values is replaced by none of
    /// its kind.
    #[track_caller]
    fn allowed_values(
        &mut self,
        old: &Option<Vec<Literal>>,
        new: &Option<Vec<Literal>>,
    ) -> Compared {
        let site = Location::caller();
        self.at_keyword("enum", |comparison| {
            comparison.refuse(site, ADD, old.is_none() && new.is_some());
            let (Some(old), Some(new)) = (old, new) else {
                return Ok(());
            };
            // Written once, where a member is first asked for: a list reordered whole asks for
            // each of its members
            let mut old_members: Option<WrittenMembers<'_>> = None;
            for index in 0..old.len().min(new.len()) {
                let (old_member, new_member) = (&old[index], &new[index]);
                let mut refused = written_differently(old_member, new_member)?;
                let of_one_kind = matches!(
                    (old_member, new_member),
                    (Literal::List(_), Literal::List(_)) | (Literal::Map(_), Literal::Map(_))
                );
                if refused && !of_one_kind {
                    let old_members = match &old_members {
                        Some(old_members) => old_members,
                        None => old_members.insert(WrittenMembers::of(old)?),
                    };
                    refused = !old_members.hold(new_member)?;
                }
                comparison.at_index(index, |comparison| {
                    comparison.refuse_as(site, "replace a member", REPLACE, refused)
                });
            }
            // A member added at the end is admitted, and none is removed
            for index in new.len()..old.len().max(new.len() + 1) {
                comparison.at_index(new.len(), |comparison| {
                    comparison.refuse_as(site, "remove a member", REMOVE, index < old.len())
                });
            }
            Ok(())
        })
    }

    /// A map of property schemas (`properties`, the contract's definitions): each entry both
    /// hold is compared as a property, an entry is added freely, and none is removed.
    fn members(
        &mut self,
        site: RuleSite,
        old: Vec<(&str, &Property)>,
        new: Vec<(&str, &Property)>,
        old_reached_inline: bool,
        new_reached_inline: bool,
    ) -> Compared {
        let old_members: BTreeMap<&str, &Property> = old.iter().copied().collect();
        let new_names: BTreeSet<&str> = new.iter().map(|(name, _)| *name).collect();
        self.object(|comparison| {
            for (name, new_member) in new {
                if let Some(old_member) = old_members.get(name) {
                    comparison.at(name, |comparison| {
                        comparison.object(|comparison| {
                            comparison.property(
                                old_member,
                                new_member,
                                old_reached_inline,
                                new_reached_inline,
                            )
                        })
                    })?;
                }
            }
            for (name, _) in old {
                comparison.at(name, |comparison| {
                    comparison.refuse_as(site, "remove an entry", REMOVE, !new_names.contains(name))
                });
            }
            Ok(())
        })
    }

    // ---- the grammar ----

    /// The keywords of a property, in the order of the grammar. `old_reached_inline` and
    /// `new_reached_inline` say whether each side is reached from its document type through
    /// inline objects alone, where the `required` of an object is left to the parsed types.
    fn property(
        &mut self,
        old: &Property,
        new: &Property,
        old_reached_inline: bool,
        new_reached_inline: bool,
    ) -> Compared {
        let old_inline_object = required_left_out(old, old_reached_inline);
        let new_inline_object = required_left_out(new, new_reached_inline);

        self.frozen("type", &old.value_type, &new.value_type)?;
        self.frozen("position", &old.position, &new.position)?;
        self.count_bound("maxLength", old.max_length, new.max_length, |old, new| {
            old < new
        });
        self.count_bound("minLength", old.min_length, new.min_length, |old, new| {
            old > new
        });
        self.frozen("byteArray", &old.byte_array, &new.byte_array)?;
        self.count_bound("minItems", old.min_items, new.min_items, |old, new| {
            old > new
        });
        self.count_bound("maxItems", old.max_items, new.max_items, |old, new| {
            old < new
        });
        self.frozen(
            "contentMediaType",
            &old.content_media_type,
            &new.content_media_type,
        )?;
        self.property_members(old, new, old_inline_object, new_inline_object)?;
        self.required_names(
            "required",
            old.required.as_deref().filter(|_| !old_inline_object),
            new.required.as_deref().filter(|_| !new_inline_object),
        );
        self.frozen(
            "additionalProperties",
            &old.additional_properties,
            &new.additional_properties,
        )?;
        self.removable("pattern", &old.pattern, &new.pattern)?;
        self.removable("format", &old.format, &new.format)?;
        self.number_bound("minimum", old.minimum, new.minimum, |old, new| old > new);
        self.number_bound("maximum", old.maximum, new.maximum, |old, new| old < new);
        self.allowed_values(&old.allowed_values, &new.allowed_values)?;
        self.element(old, new)?;
        self.frozen("$ref", &old.reference, &new.reference)?;
        // `description` is free
        self.bound(
            "maxBytes",
            old.max_bytes,
            new.max_bytes,
            |old, new| old == new,
            |old, new| old < new,
        );
        self.frozen("refersTo", &old.refers_to, &new.refers_to)?;
        self.frozen("distinctFrom", &old.distinct_from, &new.distinct_from)?;
        self.frozen("requiredSince", &old.required_since, &new.required_since)?;
        self.frozen("generatedFrom", &old.generated_from, &new.generated_from)?;
        self.frozen("encryptedFor", &old.encrypted_for, &new.encrypted_for)?;
        self.bound(
            "uniqueItems",
            old.unique_items,
            new.unique_items,
            |old, new| old == new,
            |old, new| old && !new,
        );
        self.frozen("contains", &old.contains, &new.contains)?;
        self.removable("const", &old.constant, &new.constant)?;
        self.number_bound(
            "exclusiveMaximum",
            old.exclusive_maximum,
            new.exclusive_maximum,
            |old, new| old < new,
        );
        self.number_bound(
            "exclusiveMinimum",
            old.exclusive_minimum,
            new.exclusive_minimum,
            |old, new| old > new,
        );
        self.frozen("multipleOf", &old.multiple_of, &new.multiple_of)?;
        self.frozen("maxProperties", &old.max_properties, &new.max_properties)?;
        self.frozen("minProperties", &old.min_properties, &new.min_properties)?;
        self.dependent_required(&old.dependent_required, &new.dependent_required);
        // `examples` and `$comment` are free
        self.identifier(&old.id, &new.id);
        Ok(())
    }

    /// `properties` of a property: neither added nor removed, its entries compared as
    /// [`Self::members`] compares them.
    #[track_caller]
    fn property_members(
        &mut self,
        old: &Property,
        new: &Property,
        old_inline_object: bool,
        new_inline_object: bool,
    ) -> Compared {
        let site = Location::caller();
        self.at_keyword("properties", |comparison| {
            comparison.refuse(
                site,
                ADD,
                old.properties.is_none() && new.properties.is_some(),
            );
            comparison.refuse_removal(site, old.properties.is_some() && new.properties.is_none());
            match (&old.properties, &new.properties) {
                (Some(old_members), Some(new_members)) => comparison.members(
                    site,
                    old_members
                        .iter()
                        .map(|(name, member)| (name, &member.0))
                        .collect(),
                    new_members
                        .iter()
                        .map(|(name, member)| (name, &member.0))
                        .collect(),
                    old_inline_object,
                    new_inline_object,
                ),
                _ => Ok(()),
            }
        })
    }

    /// `items`: neither added nor removed, and compared as a property.
    #[track_caller]
    fn element(&mut self, old: &Property, new: &Property) -> Compared {
        let site = Location::caller();
        let held = |items: &Option<Box<Nested<Property>>>| items.is_some();
        self.at_keyword("items", |comparison| {
            match (&old.items, &new.items) {
                (Some(old), Some(new)) => {
                    return comparison
                        .object(|comparison| comparison.property(&old.0, &new.0, false, false));
                }
                _ => {
                    comparison.refuse(site, ADD, !held(&old.items) && held(&new.items));
                    comparison.refuse_removal(site, held(&old.items) && !held(&new.items));
                }
            }
            Ok(())
        })
    }

    /// `$id`: may be added, and is neither removed nor changed.
    #[track_caller]
    fn identifier(&mut self, old: &Option<String>, new: &Option<String>) {
        let site = Location::caller();
        self.at_keyword("$id", |comparison| {
            comparison.refuse_removal(site, old.is_some() && new.is_none());
            comparison.refuse(
                site,
                REPLACE,
                matches!((old, new), (Some(old), Some(new)) if old != new),
            )
        })
    }

    /// The keywords of a document type, in the order of the grammar.
    fn document_type(
        &mut self,
        old: &DocumentTypeDefinitionV0,
        new: &DocumentTypeDefinitionV0,
        without_can_be_deleted: bool,
    ) -> Compared {
        // `type` and `additionalProperties` take one value each
        self.at_keyword("properties", |comparison| {
            comparison.members(
                Location::caller(),
                old.properties.iter().collect(),
                new.properties.iter().collect(),
                true,
                true,
            )
        })?;
        // `required` and `indices` are compared as the parsed types
        self.frozen(
            "documentsMutable",
            &old.documents_mutable,
            &new.documents_mutable,
        )?;
        if !without_can_be_deleted {
            self.frozen("canBeDeleted", &old.can_be_deleted, &new.can_be_deleted)?;
        }
        self.frozen(
            "documentsKeepHistory",
            &old.documents_keep_history,
            &new.documents_keep_history,
        )?;
        self.frozen("transferable", &old.transferable, &new.transferable)?;
        self.frozen("tradeMode", &old.trade_mode, &new.trade_mode)?;
        self.frozen(
            "creationRestrictionMode",
            &old.creation_restriction_mode,
            &new.creation_restriction_mode,
        )?;
        self.frozen(
            "signatureSecurityLevelRequirement",
            &old.signature_security_level_requirement,
            &new.signature_security_level_requirement,
        )?;
        // `description` is free
        self.frozen_name_set("transient", &old.transient, &new.transient);
        self.frozen(
            "requiresIdentityEncryptionBoundedKey",
            &old.requires_identity_encryption_bounded_key,
            &new.requires_identity_encryption_bounded_key,
        )?;
        self.frozen(
            "requiresIdentityDecryptionBoundedKey",
            &old.requires_identity_decryption_bounded_key,
            &new.requires_identity_decryption_bounded_key,
        )?;
        self.frozen("tokenCost", &old.token_cost, &new.token_cost)?;
        self.frozen(
            "documentsCountable",
            &old.documents_countable,
            &new.documents_countable,
        )?;
        self.frozen("rangeCountable", &old.range_countable, &new.range_countable)?;
        self.frozen(
            "documentsSummable",
            &old.documents_summable,
            &new.documents_summable,
        )?;
        self.frozen("rangeSummable", &old.range_summable, &new.range_summable)?;
        self.frozen(
            "documentsAverageable",
            &old.documents_averageable,
            &new.documents_averageable,
        )?;
        self.frozen(
            "rangeAverageable",
            &old.range_averageable,
            &new.range_averageable,
        )?;
        self.frozen(
            "keepsTransferHistory",
            &old.keeps_transfer_history,
            &new.keeps_transfer_history,
        )?;
        self.frozen(
            "keepsPurchaseHistory",
            &old.keeps_purchase_history,
            &new.keeps_purchase_history,
        )?;
        self.frozen(
            "keepsPricingHistory",
            &old.keeps_pricing_history,
            &new.keeps_pricing_history,
        )?;
        self.frozen("canBeErased", &old.can_be_erased, &new.can_be_erased)?;
        // `immutable` is compared as the parsed types
        self.frozen(
            "propertyConstraints",
            &old.property_constraints,
            &new.property_constraints,
        )?;
        self.frozen(
            "deleteConstraints",
            &old.delete_constraints,
            &new.delete_constraints,
        )?;
        self.frozen("retractedWhen", &old.retracted_when, &new.retracted_when)?;
        self.frozen("ownerRefersTo", &old.owner_refers_to, &new.owner_refers_to)?;
        self.frozen(
            "creatorRefersTo",
            &old.creator_refers_to,
            &new.creator_refers_to,
        )?;
        self.frozen(
            "moderatorAbilities",
            &old.moderator_abilities,
            &new.moderator_abilities,
        )?;
        self.frozen("actionFees", &old.action_fees, &new.action_fees)?;
        self.frozen("ttl", &old.ttl, &new.ttl)?;
        self.frozen("indexOnly", &old.index_only, &new.index_only)?;
        self.frozen_name_set("entryPayload", &old.entry_payload, &new.entry_payload);
        // The schema comparison has no rule for `private` and refuses a change under it as
        // the change of a keyword it does not know. The parsed types are compared before this
        // runs and refuse every change of it, so none reaches this rule
        self.frozen("private", &old.private, &new.private)?;
        self.frozen("minProperties", &old.min_properties, &new.min_properties)?;
        self.frozen("maxProperties", &old.max_properties, &new.max_properties)?;
        self.dependent_required(&old.dependent_required, &new.dependent_required);
        // `$comment` is free
        // No version that reads a definition without `permissions` builds a type declaring
        // them, so the rule refuses only where the keyword is read
        self.frozen("permissions", &old.permissions, &new.permissions)?;
        Ok(())
    }
}
