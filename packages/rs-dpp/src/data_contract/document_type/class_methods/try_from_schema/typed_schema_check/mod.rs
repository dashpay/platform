//! The check of a document type's typed definition at registration (protocol version 16),
//! which full validation runs on a definition where it runs
//! [`check_document_type_schema`](super::native_schema) on a schema.
//!
//! A definition has the shape of the grammar already: a keyword the grammar does not have, a
//! value of another kind than its keyword takes, and a name outside a closed set of names
//! cannot be held by one. What is left for registration to refuse is what the grammar leaves
//! free: the text of a name or of a path, the range of a number, the length of a list, two
//! entries of a list that must differ, and one keyword declared without another it needs.
//! Each rule here is one the schema check makes of the schema the definition writes back to,
//! so a definition is refused exactly when that schema is: the tests beside this module check
//! every case both ways.
//!
//! One rule is a definition's own. A `$ref` names one of the contract's definitions,
//! `#/$defs/<name>`, where a schema's `$ref` is a pointer that may lead to any value of its
//! JSON: a definition is not JSON, and a `$ref` of it has nothing else to name.
//!
//! The rules read the typed values. A list whose entries must differ and are more than names
//! (the members of an `enum`, the rules of an `anyOf`) is the one place values are written as
//! JSON: each entry alone, to be compared by [`is_unique`], as the schema check compares them.
//! It tells `1` from `1.0` in a long list only, and holds `0.0` and `-0.0` one value.
//!
//! A definition breaking a rule is refused with an [`InvalidDocumentTypeDefinitionError`],
//! which says where in the definition the rule is broken, by the keywords an author writes.

use super::native_schema::{is_word, number_above, number_below, SchemaRules};
use crate::consensus::basic::data_contract::InvalidDocumentTypeDefinitionError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::{Integer, Number, SortedMap};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::permissions::ACTOR_ID;
use crate::data_contract::document_type::schema::validation_schema::is_unique;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use serde::Serialize;
use serde_json::Number as JsonNumber;
use std::collections::BTreeSet;

mod document_type;
mod indexes;
mod properties;
mod references;
mod rules;
#[cfg(test)]
mod tests;

type Checked = Result<(), ProtocolError>;

// The bounds the schema check writes out where it checks a value, named here; those every
// build holds too (a shared role's leaf is held to them) live in `reference_shape`.
use super::super::reference_shape::{
    is_short_path, MAX_LISTED, MAX_NAME_CHARS, MAX_PARAMS, MAX_SHORT_TEXT_CHARS, MAX_WHERE_IN,
};

/// The longest index name and `summableOffCountIndex`.
const MAX_INDEX_NAME_CHARS: usize = 32;
/// The most properties a document type, an object or the contract's definitions declare.
const MAX_PROPERTIES: usize = 100;
/// The most indexes a document type declares. The most properties an index lists is
/// `MAX_INDEX_PROPERTIES`, beside the typed index, which a reader without this check reads too.
const MAX_INDEXES: usize = 10;
/// The most approvals `deleteSettled` asks.
const MAX_APPROVALS: u8 = 31;
/// The largest `maxLength` beside a `pattern` or a `format`.
const MAX_PATTERNED_LENGTH: u64 = 50000;
/// The largest token amount a cost names.
const MAX_TOKEN_AMOUNT: u64 = 281_474_976_710_655;
/// The size of an identifier, in bytes.
const IDENTIFIER_BYTES: u64 = 32;

/// Checks `definition`, the definition of the document type `name`, and the contract's
/// `definitions` its properties may refer to, against the rules of registration, as the schema
/// check of `check_document_type_schema` 1 checks the schema it writes back to: `permissions` is
/// not a keyword it takes.
pub(super) fn check_document_type_definition(
    name: &str,
    definition: &DocumentTypeDefinitionV0,
    definitions: Option<&SortedMap<Property>>,
    platform_version: &PlatformVersion,
) -> Checked {
    let root = Place::root(name, SchemaRules::Protocol15, platform_version);
    if definition.permissions.is_some() {
        root.at("permissions", |place| {
            place.ensure(false, || "is not a keyword of this version".to_string())
        })?;
    }
    check_definition_from_root(&root, definition, definitions)
}

/// [`check_document_type_definition`] of `check_document_type_schema` 3, as the schema check of
/// that generation: the same rules, with `permissions` a keyword a definition may declare, and
/// `$actorId` a writer a reference names and a property a rule reads.
pub(super) fn check_document_type_definition_admitting_permissions(
    name: &str,
    definition: &DocumentTypeDefinitionV0,
    definitions: Option<&SortedMap<Property>>,
    platform_version: &PlatformVersion,
) -> Checked {
    let root = Place::root(
        name,
        SchemaRules::Protocol15WithPermissions,
        platform_version,
    );
    if let Some(permissions) = &definition.permissions {
        root.at("permissions", |place| {
            document_type::permissions(place, permissions)
        })?;
    }
    check_definition_from_root(&root, definition, definitions)
}

/// The rules every generation makes of `definition`, from its `root`, and of the contract's
/// `definitions`.
fn check_definition_from_root(
    root: &Place<'_>,
    definition: &DocumentTypeDefinitionV0,
    definitions: Option<&SortedMap<Property>>,
) -> Checked {
    document_type::check(root, definition)?;
    if let Some(definitions) = definitions {
        root.at("$defs", |place| properties::definitions(place, definitions))?;
    }
    Ok(())
}

/// The refusal [`check_document_type_definition`] gives the first index of `definition`, the
/// definition of the document type `name`, that lists more properties than an index may.
/// `None` where no index does.
///
/// That one rule alone, and so not always the first refusal registration gives the document
/// type: for a reader about to build it without validation, which holds an index to what a
/// registered one lists before it builds the index structure.
pub(in crate::data_contract) fn first_index_listing_too_many_properties(
    name: &str,
    definition: &DocumentTypeDefinitionV0,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, ProtocolError> {
    let Some(indices) = &definition.indices else {
        return Ok(None);
    };
    // An index names no writer, which is all the rules of the generations tell apart here
    let checked = Place::root(name, SchemaRules::Protocol15, platform_version)
        .at("indices", |place| {
            indexes::check_no_index_lists_too_many_properties(place, indices)
        });
    match checked {
        Ok(()) => Ok(None),
        Err(ProtocolError::ConsensusError(error)) => Ok(Some(*error)),
        Err(error) => Err(error),
    }
}

/// Checks the contract's `definitions` alone, against the rules a document type holds them to
/// in [`check_document_type_definition`], for a contract that declares no document type. The
/// refusal names no document type: its document type name is empty.
pub(in crate::data_contract::document_type::class_methods) fn check_shared_definitions(
    definitions: &SortedMap<Property>,
    platform_version: &PlatformVersion,
) -> Checked {
    let rules = match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .check_document_type_schema
    {
        0 | 1 => SchemaRules::Protocol15,
        3 => SchemaRules::Protocol15WithPermissions,
        version => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::check_document_type_schema (shared definitions)".to_string(),
                known_versions: vec![0, 1, 3],
                received: version,
            })
        }
    };
    Place::root("", rules, platform_version)
        .at("$defs", |place| properties::definitions(place, definitions))
}

/// A check of one value of a definition, knowing where the value is.
struct Place<'a> {
    /// The check of the value holding this one, and this value's keyword, name or index in
    /// it.
    parent: Option<(&'a Place<'a>, String)>,
    /// The name of the document type the definition is of.
    document_type_name: &'a str,
    /// The rules of the generation of the check, chosen by its entry point: under
    /// [`SchemaRules::Protocol15WithPermissions`] a reference may name the writer `$actorId`,
    /// and a rule may read it.
    rules: SchemaRules,
    platform_version: &'a PlatformVersion,
}

impl<'a> Place<'a> {
    /// The check of a definition of the document type `document_type_name`, at its root.
    fn root(
        document_type_name: &'a str,
        rules: SchemaRules,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        Self {
            parent: None,
            document_type_name,
            rules,
            platform_version,
        }
    }

    /// Runs `check` on the member `segment` of the value in hand: a keyword, the name of a
    /// property or of a rule, or the index of an entry of a list.
    fn at<T>(
        &self,
        segment: impl ToString,
        check: impl FnOnce(&Place<'_>) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        check(&Place {
            parent: Some((self, segment.to_string())),
            document_type_name: self.document_type_name,
            rules: self.rules,
            platform_version: self.platform_version,
        })
    }

    /// Where the value in hand is: the keywords, names and indexes down to it, joined by
    /// dots. Empty at the definition's root.
    fn path(&self) -> String {
        match &self.parent {
            None => String::new(),
            Some((parent, segment)) => {
                let parent = parent.path();
                if parent.is_empty() {
                    segment.clone()
                } else {
                    format!("{parent}.{segment}")
                }
            }
        }
    }

    /// The refusal of the value in hand, which breaks the rule `message` states.
    fn fail(&self, message: impl Into<String>) -> ProtocolError {
        ProtocolError::ConsensusError(Box::new(ConsensusError::from(
            InvalidDocumentTypeDefinitionError::new(
                self.document_type_name.to_string(),
                self.path(),
                message.into(),
            ),
        )))
    }

    /// Whether `text` names the writer of a reference: `$ownerId`, or `$actorId` under
    /// [`SchemaRules::Protocol15WithPermissions`], as the schema check of the same generation
    /// reads the schema the definition writes back to.
    fn is_writer_name(&self, text: &str) -> bool {
        text == "$ownerId"
            || (self.rules == SchemaRules::Protocol15WithPermissions && text == ACTOR_ID)
    }

    /// Whether `text`, a property a rule reads, is `$actorId`, the identity signing the write,
    /// as the schema check of the same generation reads it: under
    /// [`SchemaRules::Protocol15WithPermissions`] alone, never through `$old.`.
    fn is_rule_actor(&self, text: &str) -> bool {
        self.rules == SchemaRules::Protocol15WithPermissions && text == ACTOR_ID
    }

    // ---- limits ----

    /// The longest index property name, in bytes.
    fn max_index_property_name_bytes(&self) -> usize {
        usize::from(
            self.platform_version
                .system_limits
                .max_index_property_name_bytes,
        )
    }

    /// The longest string a requirement's condition compares, in characters.
    fn max_requirement_condition_text_length(&self) -> usize {
        usize::from(
            self.platform_version
                .system_limits
                .max_document_type_requirement_condition_text_length,
        )
    }

    /// Whether a `generatedFrom` may name `sys.random.uniform` (`random_generated_from`), as
    /// the schema check of the schema the definition writes back to admits it.
    fn admits_random_generated_from(&self) -> bool {
        self.platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .random_generated_from
            .is_some()
    }

    // ---- rules ----

    /// Refuses the value in hand, with the rule `message` gives, unless `holds`.
    #[track_caller]
    fn ensure(&self, holds: bool, message: impl FnOnce() -> String) -> Checked {
        #[cfg(test)]
        if rule_is_left_out(std::panic::Location::caller()) {
            return Ok(());
        }
        if holds {
            Ok(())
        } else {
            Err(self.fail(message()))
        }
    }

    /// A text of `minimum` to `maximum` characters.
    #[track_caller]
    fn text_length(&self, text: &str, minimum: usize, maximum: Option<usize>) -> Checked {
        let length = text.chars().count();
        self.ensure(
            length >= minimum && maximum.is_none_or(|maximum| length <= maximum),
            || match maximum {
                Some(maximum) => {
                    format!("\"{text}\" is not of {minimum} to {maximum} characters")
                }
                None => format!("\"{text}\" is shorter than {minimum} characters"),
            },
        )
    }

    /// A text of 1 to 256 characters.
    #[track_caller]
    fn short_text(&self, text: &str) -> Checked {
        self.text_length(text, 1, Some(MAX_SHORT_TEXT_CHARS))
    }

    /// A name of 1 to 64 ASCII letters, digits and underscores.
    #[track_caller]
    fn word(&self, text: &str) -> Checked {
        self.ensure(is_word(text), || {
            format!("\"{text}\" is not a name of 1 to 64 letters, digits and underscores")
        })
    }

    /// A property path: names joined by dots, at most 256 characters.
    #[track_caller]
    fn property_path(&self, text: &str) -> Checked {
        self.ensure(is_short_path(text), || {
            format!("\"{text}\" is not a property path")
        })
    }

    /// A list of `minimum` to `maximum` entries, which `count` it holds.
    #[track_caller]
    fn count(&self, count: usize, minimum: usize, maximum: Option<usize>) -> Checked {
        self.ensure(
            count >= minimum && maximum.is_none_or(|maximum| count <= maximum),
            || match maximum {
                Some(maximum) => {
                    format!("{count} entries are not {minimum} to {maximum}")
                }
                None => format!("{count} entries are fewer than {minimum}"),
            },
        )
    }

    /// Texts no two of which are the same.
    #[track_caller]
    fn distinct_texts<S: AsRef<str>>(&self, texts: &[S]) -> Checked {
        #[cfg(test)]
        if rule_is_left_out(std::panic::Location::caller()) {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        for text in texts {
            let text = text.as_ref();
            if !seen.insert(text) {
                return Err(self.fail(format!("\"{text}\" is listed twice")));
            }
        }
        Ok(())
    }

    /// Values no two of which are the same, compared as their JSON is by [`is_unique`].
    #[track_caller]
    fn distinct_values<T: Serialize>(&self, values: &[T]) -> Checked {
        let written = values
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| self.fail(format!("a value does not write: {error}")))?;
        self.ensure(is_unique(&written), || {
            "two entries are the same".to_string()
        })
    }

    /// `keyword` is declared, which `declared` says, beside the keyword in hand.
    #[track_caller]
    fn requires(&self, declared: bool, keyword: &str) -> Checked {
        self.ensure(declared, || format!("requires `{keyword}` beside it"))
    }

    /// `keyword` is not declared, which `declared` says, beside the keyword in hand.
    #[track_caller]
    fn excludes(&self, declared: bool, keyword: &str) -> Checked {
        self.ensure(!declared, || format!("does not take `{keyword}` beside it"))
    }
}

#[cfg(test)]
thread_local! {
    /// The rules the check has applied on this thread, each by where it is written.
    static RULES_APPLIED: std::cell::RefCell<BTreeSet<(&'static str, u32, u32)>> =
        const { std::cell::RefCell::new(BTreeSet::new()) };
    /// The rule the check leaves out on this thread, for a test of what refuses a case.
    static RULE_LEFT_OUT: std::cell::Cell<Option<(&'static str, u32, u32)>> =
        const { std::cell::Cell::new(None) };
}

/// Records the rule written at `site` as applied, and says whether the test running on this
/// thread has left it out.
#[cfg(test)]
fn rule_is_left_out(site: &'static std::panic::Location<'static>) -> bool {
    let site = (site.file(), site.line(), site.column());
    RULES_APPLIED.with(|applied| applied.borrow_mut().insert(site));
    RULE_LEFT_OUT.get() == Some(site)
}

/// `number` as the JSON number the schema it writes holds.
fn json_number(number: Number) -> Option<JsonNumber> {
    match number {
        Number::Unsigned(integer) => Some(JsonNumber::from(integer)),
        Number::Signed(integer) => Some(JsonNumber::from(integer.get())),
        Number::Float(number) => JsonNumber::from_f64(number.get()),
    }
}

/// `integer` as the JSON number the schema it writes holds.
fn json_integer(integer: Integer) -> Option<JsonNumber> {
    match integer {
        Integer::Unsigned(integer) => Some(JsonNumber::from(integer)),
        Integer::Signed(integer) => Some(JsonNumber::from(integer.get())),
        Integer::Whole(number) => JsonNumber::from_f64(number.get()),
    }
}

/// Whether `integer` is from `minimum` to `maximum`, compared exactly across its readings.
fn integer_within(integer: Integer, minimum: i64, maximum: i64) -> bool {
    json_integer(integer)
        .is_some_and(|number| !number_below(&number, minimum) && !number_above(&number, maximum))
}

/// Whether `number` equals `expected` as a `const` compares a number: within `f64::EPSILON`.
fn number_is(number: Number, expected: f64) -> bool {
    json_number(number)
        .and_then(|number| number.as_f64())
        .is_some_and(|number| (expected - number).abs() < f64::EPSILON)
}
