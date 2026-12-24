//! The schema checks of `check_document_type_schema` 1 (protocol version 15), which full
//! validation runs at registration in place of the document meta-schema
//! (`schema/meta_schemas/document/v3/document-meta.json`), which the `jsonschema` crate
//! checked the enriched schema against through protocol version 14.
//!
//! [`check_document_type_schema`] repeats that meta-schema's rules, read from the JSON the
//! crate checked, so a repeated key reads as its last entry and every value as its JSON
//! form, with the crate's readings of an integer (a float with no fractional part is one),
//! a number bound (exact across integer and float readings), a `const` number (within
//! `f64::EPSILON`) and an array of unique items. A schema breaking one is refused with the
//! [`JsonSchemaError`] the meta-schema check returned, so the error code stays. Where the
//! meta-schema leaves a schema unchecked, a `contains` or a system property's, it also refuses
//! a `pattern` that does not compile under the regex size limit the crate compiled the whole
//! schema under once the meta-schema check passed.
//!
//! Four rules are protocol version 15's own. An index property name is at most 255 bytes, the
//! longest key GroveDB stores, where the meta-schema took 256 characters. In a list that
//! must be unique, such as an `enum`'s members, `0.0` and `-0.0` are one value however long
//! the list, as the native document validator compares them. A document schema may
//! declare `private` (`{ "entrySize": n }`, an integer from 1 and no other key), which the
//! meta-schema refused as an unknown key: a private document type, read by
//! `parse_private_document` 0. Generation 1 also permits `buckets` from protocol version 16.
//! Every version selecting this check parses the key (a test over
//! the version tables holds them to it), so a type is never registered public with a schema
//! saying it is private. And no object of a document schema as sent, at its root or below
//! it, or of the contract's `$defs`, names a key twice ([`refuse_a_repeated_doctype_key`]),
//! which the meta-schema could not see: the JSON it checked kept only the last entry of a
//! repeated key.
//!
//! [`check_validation_schema`] then requires the type to have a typed validation schema,
//! which documents of every type registered from protocol version 15 are checked against
//! natively, and every `pattern` it holds to compile under the `regex` crate's default size
//! limit, one only a `$ref` reaches included.
//!
//! [`check_document_type_schema_as_meta_schema`] is the schema check of
//! `check_document_type_schema` 0 (protocol versions 1 to 14): document meta-schemas v0 to v2
//! as the JSON Schema they are written in (`legacy_schema`), and meta-schema v3 by
//! [`check_document_type_schema_as_meta_schema_v3`], which holds a
//! schema to meta-schema v3's rules alone ([`SchemaRules::MetaSchemaV3`]): none of the four
//! rules above, and none of the grammar protocol version 15 added to the checks (a `refersTo`
//! naming its target through the referring document, `documentTypeRequirements`, a contest
//! decided by a vote among documents, the `sys.tokens.decimals` function, a `countOf` or
//! `sumOf` filter matching any element of an array (`{ "in": path }`) and the `canBeErased`
//! key). Nor does it compile the patterns of a schema the meta-schema leaves unchecked, a
//! `contains` or a system property's: it then refuses what compiling the schema refused
//! ([`LegacySchema::compile`]), which reaches a definition of the contract's `$defs` only
//! through a reference an `unevaluatedProperties` follows.
//!
//! [`JsonSchemaError`]: crate::consensus::basic::json_schema_error::JsonSchemaError

use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::shared_validation::SharedValidation;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::permissions::ACTOR_ID;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::schema::legacy_schema::{
    unique_as_the_meta_schema_check_compared, LegacySchema, REGISTRATION_PATTERN_SIZE_LIMIT,
};
use crate::data_contract::document_type::schema::validation_schema::{
    equal_json, is_unique, reads_integer_type_names, validator_regex_within,
    DocumentSchemaValidator,
};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use num_cmp::NumCmp;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::{json, Map as JsonMap, Number as JsonNumber, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "legacy-schema-validation")]
use std::sync::OnceLock;

mod constraints;
#[cfg(all(test, feature = "legacy-schema-validation"))]
mod crate_parity_tests;
mod document_type;
mod indexes;
mod properties;
mod references;
#[cfg(test)]
mod tests;

/// The keys a document schema may hold, for the tests guarding what reads them.
#[cfg(test)]
pub(in crate::data_contract) use document_type::ROOT_KEYS as DOCUMENT_SCHEMA_ROOT_KEYS;

/// The keys a document schema may hold under generation 3 of the native check, which admits
/// `permissions`, for the tests guarding what reads them.
#[cfg(test)]
pub(in crate::data_contract) use document_type::ROOT_KEYS_WITH_PERMISSIONS as DOCUMENT_SCHEMA_ROOT_KEYS_WITH_PERMISSIONS;

// What the check of a typed definition shares with this one
pub(super) use document_type::SYSTEM_PROPERTIES;
pub(super) use properties::{ARRAY_ITEM_KEYS, IDENTIFIER_MEDIA_TYPE, PATTERN_SIZE_LIMIT};
pub(super) use references::REFERRING_DOCUMENT_PREFIX;

/// The meta-schema's pattern of a name: 1 to 64 ASCII letters, digits and underscores.
const WORD_PATTERN: &str = "^[a-zA-Z0-9_]{1,64}$";

/// The meta-schema's pattern of a property path: names joined by dots.
const PATH_PATTERN: &str = "^[a-zA-Z0-9_]{1,64}(\\.[a-zA-Z0-9_]{1,64})*$";

/// The meta-schema's pattern of a property path or `$ownerId`.
const OWNER_OR_PATH_PATTERN: &str = "^(\\$ownerId|[a-zA-Z0-9_]{1,64}(\\.[a-zA-Z0-9_]{1,64})*)$";

/// The meta-schema's pattern of a property path, `$ownerId` or `$id`.
const OWNER_ID_OR_PATH_PATTERN: &str =
    "^(\\$ownerId|\\$id|[a-zA-Z0-9_]{1,64}(\\.[a-zA-Z0-9_]{1,64})*)$";

/// The meta-schema's pattern of what a rule may read of a referenced document.
const REFERENCED_PROPERTY_PATTERN: &str = "^(\\$id|\\$ownerId|\\$creatorId|\\$(created|updated|transferred)At(BlockHeight|CoreBlockHeight)?|[a-zA-Z0-9_]{1,64}(\\.[a-zA-Z0-9_]{1,64})*)$";

// The system timestamps a rule or a `where` bound may read, and the names a path is made of:
// limits every build holds, defined once
pub(super) use super::super::reference_shape::{is_path, is_word, TIMESTAMP_PROPERTIES};

/// Refuses a key an object of the document `schema` of the type `name`, or of the contract's
/// `schema_defs`, names more than once, at the schema's root or anywhere below it, as full
/// validation does under `check_document_type_schema` 1. Run on the schema and `$defs` as
/// sent, before the parser expands their property type shorthands (which keep the last of
/// a repeated `type` or `size` and drop the rest) and before any check reads them as JSON,
/// which keeps only the last entry of a repeated key. The document type parser reads the
/// first entry of many a repeated key (every document type keyword at the root, `required`
/// and `transient` down a nested `properties`, an index's keys, a moderator ability), where
/// the schema checks and the document validator read the last, and its own walks disagree
/// below the root (the `required` walk reads the first `properties` of a nested object, the
/// property walk the last), so the type the chain parsed could differ from the one its schema
/// shows. A private type's schema root is held to the rule on every parse
/// (`declares_private_document`); this one holds at registration only, so a contract stored
/// before protocol version 15 still loads as it was written. The walk is linear in the
/// schema's size and recurses no deeper than decoding the schema did. It reads every value,
/// whatever a `$ref` or annotation in it says, and counts in `read` each value it reads,
/// for the caller to bill on a refusal.
pub(super) fn refuse_a_repeated_doctype_key(
    schema: &Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    name: &str,
    read: &mut u64,
) -> Result<(), ProtocolError> {
    let repeated = first_repeated_key_of_schema(schema, read)
        .or_else(|| first_repeated_key_of_definitions(schema_defs, read));
    match repeated {
        None => Ok(()),
        Some(repeated) => Err(consensus_or_protocol_data_contract_error(
            DataContractError::InvalidContractStructure(format!(
                "document type \"{name}\" declares `{}` more than once {}: \
                 the document type parser may read its first entry where the \
                 schema checks read its last",
                repeated.key(),
                repeated.place()
            )),
        )),
    }
}

/// A key an object of a document schema, or of a contract's `$defs`, names more than once.
pub(in crate::data_contract) struct RepeatedKey {
    key: String,
    /// The path of the object naming it: empty at a document schema's root,
    /// `$defs.<name>...` in a definition.
    path: String,
}

impl RepeatedKey {
    /// The key named more than once.
    pub(in crate::data_contract) fn key(&self) -> &str {
        &self.key
    }

    /// Where the object naming it is, as a refusal words it.
    pub(in crate::data_contract) fn place(&self) -> String {
        if self.path.is_empty() {
            "at its root".to_string()
        } else {
            format!("at `{}`", self.path)
        }
    }
}

/// The first key an object of the document `schema` names more than once, at its root or
/// anywhere below it, walking as [`refuse_a_repeated_doctype_key`] does and counting in
/// `read` each value it reads. `None` when no object repeats a key.
pub(in crate::data_contract) fn first_repeated_key_of_schema(
    schema: &Value,
    read: &mut u64,
) -> Option<RepeatedKey> {
    first_repeated_key_within(schema, &mut String::new(), read)
}

/// [`first_repeated_key_of_schema`] over each definition of a contract's `schema_defs`, in
/// the order of their names.
pub(in crate::data_contract) fn first_repeated_key_of_definitions(
    schema_defs: Option<&BTreeMap<String, Value>>,
    read: &mut u64,
) -> Option<RepeatedKey> {
    schema_defs.into_iter().flatten().find_map(|(name, value)| {
        first_repeated_key_within(value, &mut format!("$defs.{name}"), read)
    })
}

/// The first repeated key of `value`, found at `path` within the schema (empty at its
/// root), and of everything it holds.
fn first_repeated_key_within(
    value: &Value,
    path: &mut String,
    read: &mut u64,
) -> Option<RepeatedKey> {
    *read = read.saturating_add(1);
    match value {
        Value::Map(map) => {
            let mut declared = BTreeSet::new();
            for (key, entry) in map {
                // A key that is not text is refused by the checks that follow; its entry is
                // read here, so it is counted, but not walked into
                let Some(key) = key.as_text() else {
                    *read = read.saturating_add(1);
                    continue;
                };
                if !declared.insert(key) {
                    return Some(RepeatedKey {
                        key: key.to_string(),
                        path: path.clone(),
                    });
                }
                let len = path.len();
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(key);
                let repeat = first_repeated_key_within(entry, path, read);
                path.truncate(len);
                if repeat.is_some() {
                    return repeat;
                }
            }
            None
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let len = path.len();
                path.push_str(&format!("[{index}]"));
                let repeat = first_repeated_key_within(item, path, read);
                path.truncate(len);
                if repeat.is_some() {
                    return repeat;
                }
            }
            None
        }
        _ => None,
    }
}

/// The rules a check holds a document schema to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::data_contract) enum SchemaRules {
    /// The rules of document meta-schema v3, as the `jsonschema` crate read them
    /// (`check_document_type_schema` 0 at protocol version 14). Only a build with the
    /// `legacy-schema-validation` feature holds a schema to them.
    #[cfg(feature = "legacy-schema-validation")]
    MetaSchemaV3,
    /// Protocol version 15's (`check_document_type_schema` 1): meta-schema v3's, with the four
    /// rules of its own and the grammar it adds.
    Protocol15,
    /// Protocol version 15's with document permissions (`check_document_type_schema` 3):
    /// `permissions` among the keys of a document schema, `$actorId` naming the writer
    /// wherever a reference may name `$ownerId`, and `$actorId` a property a rule reads.
    Protocol15WithPermissions,
}

/// Checks `root`, a document type's schema with the contract's `$defs` and the base schema
/// added and its property type shorthands expanded, against the rules of the document
/// meta-schema, as full validation does under `check_document_type_schema` 1.
pub(super) fn check_document_type_schema(
    root: &Value,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let root = validating_json(root)?;
    Checker::new(SchemaRules::Protocol15, platform_version)?.root(&root)
}

/// [`check_document_type_schema`] of `check_document_type_schema` 3: the same rules, with
/// `permissions` among the keys of a document schema, `$actorId` naming the writer wherever a
/// reference may name `$ownerId`, and `$actorId` a property a rule reads
/// ([`SchemaRules::Protocol15WithPermissions`]).
pub(super) fn check_document_type_schema_admitting_permissions(
    root: &Value,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let root = validating_json(root)?;
    Checker::new(SchemaRules::Protocol15WithPermissions, platform_version)?.root(&root)
}

/// The document meta-schemas v0 to v2 as written, each with the regex size limit the JSON
/// Schema validator read a `pattern` of a schema under when it held the schema to that
/// meta-schema: v0 under the `regex` crate's default, v1 and v2 under
/// [`REGISTRATION_PATTERN_SIZE_LIMIT`].
#[cfg(feature = "legacy-schema-validation")]
const DOCUMENT_META_SCHEMAS: [(&str, Option<usize>); 3] = [
    (
        include_str!("../../../../../../schema/meta_schemas/document/v0/document-meta.json"),
        None,
    ),
    (
        include_str!("../../../../../../schema/meta_schemas/document/v1/document-meta.json"),
        Some(REGISTRATION_PATTERN_SIZE_LIMIT),
    ),
    (
        include_str!("../../../../../../schema/meta_schemas/document/v2/document-meta.json"),
        Some(REGISTRATION_PATTERN_SIZE_LIMIT),
    ),
];

/// The document meta-schema v0, v1 or v2, compiled once. One that does not parse or does not
/// compile is an error of this code, reported each time with the file and the cause.
#[cfg(feature = "legacy-schema-validation")]
fn document_meta_schema(version: u16) -> Result<&'static LegacySchema, ProtocolError> {
    static COMPILED: [OnceLock<Result<LegacySchema, String>>; 3] =
        [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let place = usize::from(version);
    let (compiled, (text, pattern_size_limit)) = COMPILED
        .get(place)
        .zip(DOCUMENT_META_SCHEMAS.get(place))
        .ok_or_else(|| {
            ProtocolError::CorruptedCodeExecution(format!(
                "no document meta-schema v{version} is held"
            ))
        })?;
    compiled
        .get_or_init(|| {
            let meta_schema = serde_json::from_str(text)
                .map_err(|error| format!("it does not parse: {error}"))?;
            LegacySchema::compile(meta_schema, *pattern_size_limit).map_err(|refusal| {
                format!(
                    "it does not compile: {} ({})",
                    refusal.message, refusal.keyword
                )
            })
        })
        .as_ref()
        .map_err(|cause| {
            ProtocolError::CorruptedCodeExecution(format!(
                "document meta-schema v{version} \
                 (schema/meta_schemas/document/v{version}/document-meta.json): {cause}"
            ))
        })
}

/// Checks `root`, the enriched schema of a document type, as full validation does through
/// protocol version 14 (`check_document_type_schema` 0, and generation 0 of the parser): against
/// the document meta-schema `document_type_schema_version` names, then against what compiling
/// the schema refuses, with patterns under [`REGISTRATION_PATTERN_SIZE_LIMIT`]. Returns the
/// schema as compiled, which the type keeps for the documents checked on it.
///
/// Meta-schemas v0 to v2 are held as the JSON Schema they are written in, by
/// [`LegacySchema`]; meta-schema v3 by the rules written out here
/// ([`check_document_type_schema_as_meta_schema_v3`]). Every refusal is a
/// [`JsonSchemaError`]; a schema that does not convert to JSON is refused with a
/// [`ValueError`].
///
/// [`JsonSchemaError`]: crate::consensus::basic::json_schema_error::JsonSchemaError
/// [`ValueError`]: crate::consensus::basic::value_error::ValueError
#[cfg(feature = "legacy-schema-validation")]
pub(super) fn check_document_type_schema_as_meta_schema(
    root: &Value,
    document_type_schema_version: u16,
    method_name: &str,
    platform_version: &PlatformVersion,
) -> Result<LegacySchema, ProtocolError> {
    match document_type_schema_version {
        0..=2 => {
            let root = validating_json(root)?;
            document_meta_schema(document_type_schema_version)?
                .validate(&root)
                .map_err(|violation| ProtocolError::ConsensusError(Box::new(violation.into())))?;
            compiled_as_registration_compiles(root)
        }
        3 => check_document_type_schema_as_meta_schema_v3(root, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: method_name.to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        }),
    }
}

/// Checks `root`, the enriched schema of a document type, as full validation does at protocol
/// version 14 with document meta-schema v3: against the rules of the meta-schema as the JSON
/// Schema validator of that version read them, then against what compiling the schema
/// refuses, returning it as compiled. Every refusal is a [`JsonSchemaError`]; a schema that
/// does not convert to JSON is refused with a [`ValueError`].
///
/// [`JsonSchemaError`]: crate::consensus::basic::json_schema_error::JsonSchemaError
/// [`ValueError`]: crate::consensus::basic::value_error::ValueError
#[cfg(feature = "legacy-schema-validation")]
pub(super) fn check_document_type_schema_as_meta_schema_v3(
    root: &Value,
    platform_version: &PlatformVersion,
) -> Result<LegacySchema, ProtocolError> {
    let root = validating_json(root)?;
    Checker::new(SchemaRules::MetaSchemaV3, platform_version)?.root(&root)?;
    compiled_as_registration_compiles(root)
}

/// `root` compiled as registration compiled a schema through protocol version 14, its
/// patterns under [`REGISTRATION_PATTERN_SIZE_LIMIT`], or the refusal of that compile.
#[cfg(feature = "legacy-schema-validation")]
fn compiled_as_registration_compiles(root: JsonValue) -> Result<LegacySchema, ProtocolError> {
    LegacySchema::compile(root, Some(REGISTRATION_PATTERN_SIZE_LIMIT))
        .map_err(|refusal| ProtocolError::ConsensusError(Box::new(refusal.into())))
}

/// `root` as the JSON the schema checks read, or the consensus error of one that has no JSON
/// form.
fn validating_json(root: &Value) -> Result<JsonValue, ProtocolError> {
    root.try_to_validating_json().map_err(|e| {
        ProtocolError::ConsensusError(
            ConsensusError::BasicError(BasicError::ValueError(e.into())).into(),
        )
    })
}

/// Requires the type whose expanded schema is `schema`, with the contract's expanded
/// `$defs`, to have a typed validation schema, refusing one it does not represent, and every
/// pattern it holds to compile. Returns the native validator built of it, with its patterns
/// compiled, which the type keeps.
pub(super) fn check_validation_schema(
    schema: &Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    platform_version: &PlatformVersion,
) -> Result<DocumentSchemaValidator, ProtocolError> {
    let root = DocumentType::enrich_with_base_schema(
        schema.clone(),
        schema_defs.map(|defs| Value::from(defs.clone())),
        platform_version,
    )?;
    // Document validation refuses the documents of a type whose validator does not build, a
    // cycle of references that consumes nothing included: registration refuses the type
    with_compiled_patterns(DocumentSchemaValidator::try_from_root(
        &root,
        platform_version,
    ))
}

/// [`check_validation_schema`] for a document type registered from its typed `definition`,
/// with the contract's typed `definitions` (protocol version 16): the native validator is
/// built from the definition, the one built of the schema it writes back to, and its
/// patterns compiled alike.
pub(super) fn check_definition_validation_schema(
    definition: &DocumentTypeDefinitionV0,
    definitions: Option<&SortedMap<Property>>,
    shared: Option<&mut SharedValidation<'_>>,
    platform_version: &PlatformVersion,
) -> Result<DocumentSchemaValidator, ProtocolError> {
    with_compiled_patterns(DocumentSchemaValidator::try_from_definition(
        definition,
        definitions,
        shared,
        platform_version,
    ))
}

/// `built`, the native validator of a document type, with every pattern it holds compiled,
/// each refusal of the type a consensus error.
fn with_compiled_patterns(
    built: Result<DocumentSchemaValidator, ProtocolError>,
) -> Result<DocumentSchemaValidator, ProtocolError> {
    let refusal = |error| match error {
        ProtocolError::DataContractError(refusal) => {
            consensus_or_protocol_data_contract_error(refusal)
        }
        error => error,
    };
    let validator = built.map_err(refusal)?;
    // The validator compiles a pattern the first time a value reaches it, and refuses a value
    // reaching one that does not compile: registration refuses the type instead. The schema
    // checks above compiled the patterns they read; this reaches the rest, one only a `$ref`
    // into a value they do not read as a schema reaches
    validator.compile_patterns().map_err(refusal)?;
    Ok(validator)
}

/// A check of one value of a document schema, knowing where the value is.
struct Checker<'a> {
    /// The check of the value holding this one, and this value's key or index in it.
    parent: Option<(&'a Checker<'a>, String)>,
    /// The rules the schema is held to.
    rules: SchemaRules,
    /// The longest index property name, in bytes (`max_index_property_name_bytes`).
    max_index_property_name_bytes: usize,
    /// The longest string a slot's `when` is written with, in characters
    /// (`max_document_type_requirement_condition_text_length`).
    max_requirement_condition_text_length: usize,
    /// Whether a `type` may name the integer type a value is stored as, `u8` to `i64`
    /// (`integer_type_names`, from protocol version 16).
    integer_type_names: bool,
    /// The private declaration uses the same version slot as its parser.
    platform_version: &'a PlatformVersion,
}

type Checked = Result<(), ProtocolError>;

impl<'a> Checker<'a> {
    /// The check of a document schema against `rules`, under the limits of
    /// `platform_version`. Refuses a generation of `integer_type_names` this check does not
    /// know, as the parser and the validation schema's builder do.
    fn new(
        rules: SchemaRules,
        platform_version: &'a PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let integer_type_names = reads_integer_type_names(platform_version)?;
        Ok(Self {
            parent: None,
            rules,
            max_index_property_name_bytes: usize::from(
                platform_version.system_limits.max_index_property_name_bytes,
            ),
            max_requirement_condition_text_length: usize::from(
                platform_version
                    .system_limits
                    .max_document_type_requirement_condition_text_length,
            ),
            integer_type_names,
            platform_version,
        })
    }

    /// Whether `text` names the writer of a reference: `$ownerId`, or `$actorId` under
    /// [`SchemaRules::Protocol15WithPermissions`], the rules of the generation that admits it.
    /// The entry points of generations 1 and 2 never hold a schema to those rules, so they read
    /// `$ownerId` alone, as before generation 3 existed.
    fn is_writer_name(&self, text: &str) -> bool {
        text == "$ownerId"
            || (self.rules == SchemaRules::Protocol15WithPermissions && text == ACTOR_ID)
    }

    /// Whether `text`, a property a rule of `propertyConstraints` or `deleteConstraints` reads,
    /// is `$actorId`, the identity signing the write, which a rule reads under
    /// [`SchemaRules::Protocol15WithPermissions`] alone, never through `$old.`: the parse
    /// selected beside it (`parse_property_constraints` 2) reads it as an identifier.
    fn is_rule_actor(&self, text: &str) -> bool {
        self.rules == SchemaRules::Protocol15WithPermissions && text == ACTOR_ID
    }
}

impl Checker<'_> {
    /// Runs `check` on the member `segment` of the value in hand.
    fn at<T>(
        &self,
        segment: impl ToString,
        check: impl FnOnce(&Checker<'_>) -> Result<T, ProtocolError>,
    ) -> Result<T, ProtocolError> {
        check(&Checker {
            parent: Some((self, segment.to_string())),
            rules: self.rules,
            max_index_property_name_bytes: self.max_index_property_name_bytes,
            max_requirement_condition_text_length: self.max_requirement_condition_text_length,
            integer_type_names: self.integer_type_names,
            platform_version: self.platform_version,
        })
    }

    /// The JSON pointer to the value in hand.
    fn instance_path(&self) -> String {
        match &self.parent {
            None => String::new(),
            Some((parent, segment)) => format!(
                "{}/{}",
                parent.instance_path(),
                segment.replace('~', "~0").replace('/', "~1")
            ),
        }
    }

    /// The error of the value in hand failing `keyword`.
    fn fail(&self, keyword: &str, message: impl Into<String>) -> ProtocolError {
        self.fail_with(keyword, message, json!({}), "")
    }

    fn fail_with(
        &self,
        keyword: &str,
        message: impl Into<String>,
        params: JsonValue,
        property_name: &str,
    ) -> ProtocolError {
        let instance_path = self.instance_path();
        ProtocolError::ConsensusError(Box::new(ConsensusError::BasicError(
            BasicError::JsonSchemaError(JsonSchemaError::new(
                message.into(),
                keyword.to_string(),
                instance_path,
                String::new(),
                params.into(),
                property_name.to_string(),
            )),
        )))
    }

    /// The error of a value of none of `types`, with the parameter the meta-schema check gave:
    /// the type, or the list of them in alphabetical order.
    fn type_error(&self, value: &JsonValue, types: &[&str]) -> ProtocolError {
        let mut types = types.to_vec();
        types.sort_unstable();
        let (described, param) = match types.as_slice() {
            [single] => (format!("\"{single}\""), json!(single)),
            types => (
                types
                    .iter()
                    .map(|single| format!("\"{single}\""))
                    .collect::<Vec<_>>()
                    .join(", "),
                json!(types),
            ),
        };
        let plural = if types.len() == 1 { "" } else { "s" };
        self.fail_with(
            "type",
            format!("{value} is not of type{plural} {described}"),
            json!({ "type": param }),
            "",
        )
    }

    /// The error of a string that does not match `pattern`, one of the meta-schema's.
    fn pattern_error(&self, value: &JsonValue, pattern: &str) -> ProtocolError {
        self.fail_with(
            "pattern",
            format!("{value} does not match \"{pattern}\""),
            json!({ "pattern": pattern }),
            "",
        )
    }

    /// The error of a value the meta-schema's `not` refuses, with the schema it negates.
    fn not_error(&self, negated: JsonValue, message: &str) -> ProtocolError {
        self.fail_with("not", message, json!({ "not": negated }), "")
    }

    // ---- primitives, as the meta-schema check read them ----

    fn object<'v>(
        &self,
        value: &'v JsonValue,
    ) -> Result<&'v JsonMap<String, JsonValue>, ProtocolError> {
        value
            .as_object()
            .ok_or_else(|| self.type_error(value, &["object"]))
    }

    fn array<'v>(&self, value: &'v JsonValue) -> Result<&'v Vec<JsonValue>, ProtocolError> {
        value
            .as_array()
            .ok_or_else(|| self.type_error(value, &["array"]))
    }

    fn string<'v>(&self, value: &'v JsonValue) -> Result<&'v str, ProtocolError> {
        value
            .as_str()
            .ok_or_else(|| self.type_error(value, &["string"]))
    }

    fn boolean(&self, value: &JsonValue) -> Checked {
        if value.is_boolean() {
            Ok(())
        } else {
            Err(self.type_error(value, &["boolean"]))
        }
    }

    fn number(&self, value: &JsonValue) -> Checked {
        if value.is_number() {
            Ok(())
        } else {
            Err(self.type_error(value, &["number"]))
        }
    }

    /// An integer, as the meta-schema check read one, from `minimum` to `maximum`.
    fn integer(&self, value: &JsonValue, minimum: Option<i64>, maximum: Option<i64>) -> Checked {
        let Some(number) = value.as_number().filter(|number| is_integer(number)) else {
            return Err(self.type_error(value, &["integer"]));
        };
        if let Some(minimum) = minimum {
            if number_below(number, minimum) {
                return Err(self.fail_with(
                    "minimum",
                    format!("{value} is less than the minimum of {minimum}"),
                    json!({ "minimum": minimum }),
                    "",
                ));
            }
        }
        if let Some(maximum) = maximum {
            if number_above(number, maximum) {
                return Err(self.fail_with(
                    "maximum",
                    format!("{value} is greater than the maximum of {maximum}"),
                    json!({ "maximum": maximum }),
                    "",
                ));
            }
        }
        Ok(())
    }

    fn non_negative_integer(&self, value: &JsonValue) -> Checked {
        self.integer(value, Some(0), None)
    }

    /// A string of `minimum` to `maximum` characters.
    fn string_of_length<'v>(
        &self,
        value: &'v JsonValue,
        minimum: usize,
        maximum: Option<usize>,
    ) -> Result<&'v str, ProtocolError> {
        let text = self.string(value)?;
        let length = text.chars().count();
        if length < minimum {
            return Err(self.fail_with(
                "minLength",
                format!("{value} is shorter than {minimum} characters"),
                json!({ "minLength": minimum }),
                "",
            ));
        }
        if let Some(maximum) = maximum {
            if length > maximum {
                return Err(self.fail_with(
                    "maxLength",
                    format!("{value} is longer than {maximum} characters"),
                    json!({ "maxLength": maximum }),
                    "",
                ));
            }
        }
        Ok(text)
    }

    /// One of `allowed`, compared as the meta-schema check compared an `enum` member.
    fn one_of(&self, value: &JsonValue, allowed: &[JsonValue]) -> Checked {
        if allowed.iter().any(|member| equal_json(value, member)) {
            Ok(())
        } else {
            Err(self.fail_with(
                "enum",
                format!(
                    "{value} is not one of {}",
                    JsonValue::from(allowed.to_vec())
                ),
                json!({ "enum": allowed }),
                "",
            ))
        }
    }

    fn one_of_strings(&self, value: &JsonValue, allowed: &[&str]) -> Checked {
        self.one_of(
            value,
            &allowed.iter().map(|text| json!(text)).collect::<Vec<_>>(),
        )
    }

    fn one_of_integers(&self, value: &JsonValue, allowed: &[u64]) -> Checked {
        self.one_of(
            value,
            &allowed
                .iter()
                .map(|number| json!(number))
                .collect::<Vec<_>>(),
        )
    }

    /// Equal to `expected`, as the meta-schema check compared a `const`: a number within
    /// `f64::EPSILON`.
    fn constant(&self, value: &JsonValue, expected: &JsonValue) -> Checked {
        let equal = match (value, expected) {
            (_, JsonValue::Number(expected)) => value.as_f64().is_some_and(|value| {
                (expected.as_f64().unwrap_or(f64::NAN) - value).abs() < f64::EPSILON
            }),
            _ => equal_json(value, expected),
        };
        if equal {
            Ok(())
        } else {
            Err(self.fail_with(
                "const",
                format!("{expected} was expected"),
                json!({ "allowedValue": expected }),
                "",
            ))
        }
    }

    /// No key of `map` outside `allowed`, as the meta-schema's `additionalProperties: false`.
    fn closed(&self, map: &JsonMap<String, JsonValue>, allowed: &[&str]) -> Checked {
        let unexpected = unexpected_keys(map, allowed);
        if unexpected.is_empty() {
            return Ok(());
        }
        Err(self.fail_with(
            "additionalProperties",
            format!("additional properties are not allowed ({unexpected:?} were unexpected)"),
            json!({ "additionalProperties": unexpected }),
            "",
        ))
    }

    /// No key of `map` outside `allowed`, as the meta-schema's `unevaluatedProperties: false`,
    /// which closes a property schema.
    fn closed_to_unevaluated(&self, map: &JsonMap<String, JsonValue>, allowed: &[&str]) -> Checked {
        let unexpected = unexpected_keys(map, allowed);
        if unexpected.is_empty() {
            return Ok(());
        }
        Err(self.fail_with(
            "unevaluatedProperties",
            format!("unevaluated properties are not allowed ({unexpected:?} were unexpected)"),
            json!({ "unexpected": unexpected }),
            "",
        ))
    }

    fn required(&self, map: &JsonMap<String, JsonValue>, names: &[&str]) -> Checked {
        match names.iter().find(|name| !map.contains_key(**name)) {
            None => Ok(()),
            Some(missing) => Err(self.fail_with(
                "required",
                format!("\"{missing}\" is a required property"),
                json!({ "missingProperty": missing }),
                missing,
            )),
        }
    }

    /// `name` absent from `map`, as a `false` subschema for it requires.
    fn absent(&self, map: &JsonMap<String, JsonValue>, name: &str) -> Checked {
        if map.contains_key(name) {
            self.at(name, |c| {
                Err(c.fail("falseSchema", format!("\"{name}\" is not allowed here")))
            })
        } else {
            Ok(())
        }
    }

    /// `check`, as a branch of the meta-schema's `keyword` (`anyOf` or `oneOf`): a value it
    /// refuses is refused here as matching no branch, where the meta-schema check reported it.
    fn within(
        &self,
        keyword: &str,
        value: &JsonValue,
        check: impl FnOnce(&Self) -> Checked,
    ) -> Checked {
        check(self).map_err(|_| {
            self.fail(
                keyword,
                format!("{value} is not valid under any of the given schemas"),
            )
        })
    }

    fn property_count(
        &self,
        map: &JsonMap<String, JsonValue>,
        minimum: Option<usize>,
        maximum: Option<usize>,
    ) -> Checked {
        if let Some(minimum) = minimum {
            if map.len() < minimum {
                return Err(self.fail_with(
                    "minProperties",
                    format!("an object with fewer than {minimum} properties is not allowed"),
                    json!({ "minProperties": minimum }),
                    "",
                ));
            }
        }
        if let Some(maximum) = maximum {
            if map.len() > maximum {
                return Err(self.fail_with(
                    "maxProperties",
                    format!("an object with more than {maximum} properties is not allowed"),
                    json!({ "maxProperties": maximum }),
                    "",
                ));
            }
        }
        Ok(())
    }

    fn item_count(
        &self,
        items: &[JsonValue],
        minimum: Option<usize>,
        maximum: Option<usize>,
    ) -> Checked {
        if let Some(minimum) = minimum {
            if items.len() < minimum {
                return Err(self.fail_with(
                    "minItems",
                    format!("an array with fewer than {minimum} items is not allowed"),
                    json!({ "minItems": minimum }),
                    "",
                ));
            }
        }
        if let Some(maximum) = maximum {
            if items.len() > maximum {
                return Err(self.fail_with(
                    "maxItems",
                    format!("an array with more than {maximum} items is not allowed"),
                    json!({ "maxItems": maximum }),
                    "",
                ));
            }
        }
        Ok(())
    }

    /// No two of `items` alike: as the meta-schema check compared them under
    /// [`SchemaRules::MetaSchemaV3`] ([`unique_as_the_meta_schema_check_compared`]), with
    /// `0.0` and `-0.0` one value at every length under [`SchemaRules::Protocol15`].
    fn unique(&self, items: &[JsonValue]) -> Checked {
        let unique = match self.rules {
            #[cfg(feature = "legacy-schema-validation")]
            SchemaRules::MetaSchemaV3 => unique_as_the_meta_schema_check_compared(items),
            SchemaRules::Protocol15 | SchemaRules::Protocol15WithPermissions => is_unique(items),
        };
        if unique {
            Ok(())
        } else {
            Err(self.fail("uniqueItems", "the array has non-unique elements"))
        }
    }

    /// Whether the grammar protocol version 15 adds to the checks is admitted.
    fn admits_protocol_15_grammar(&self) -> bool {
        matches!(
            self.rules,
            SchemaRules::Protocol15 | SchemaRules::Protocol15WithPermissions
        )
    }

    /// A name of 1 to 64 ASCII letters, digits and underscores.
    fn word(&self, value: &JsonValue) -> Checked {
        let text = self.string(value)?;
        if is_word(text) {
            Ok(())
        } else {
            Err(self.pattern_error(value, WORD_PATTERN))
        }
    }

    /// A property path: words joined by dots, at most 256 characters.
    fn path(&self, value: &JsonValue) -> Checked {
        let text = self.string_of_length(value, 1, Some(256))?;
        if is_path(text) {
            Ok(())
        } else {
            Err(self.pattern_error(value, PATH_PATTERN))
        }
    }

    /// An array of strings, no two alike.
    fn string_array(&self, value: &JsonValue) -> Checked {
        let items = self.array(value)?;
        for (index, item) in items.iter().enumerate() {
            self.at(index, |c| c.string(item).map(drop))?;
        }
        self.unique(items)
    }

    /// `check` on the member `name` of `map`, when there is one.
    fn member(
        &self,
        map: &JsonMap<String, JsonValue>,
        name: &str,
        check: impl FnOnce(&Checker<'_>, &JsonValue) -> Checked,
    ) -> Checked {
        match map.get(name) {
            Some(value) => self.at(name, |c| check(c, value)),
            None => Ok(()),
        }
    }

    fn member_constant(
        &self,
        map: &JsonMap<String, JsonValue>,
        name: &str,
        expected: JsonValue,
    ) -> Checked {
        self.member(map, name, |c, value| c.constant(value, &expected))
    }

    // ---- names and choices ----

    /// The meta-schema's `propertyNames` error on the object in hand: its key `name` breaks
    /// `keyword` with `params`. The error of the name alone is nested as the meta-schema
    /// check nested it, but for the meta-schema location it also gave.
    fn name_error(
        &self,
        name: &str,
        keyword: &str,
        params: JsonValue,
        message: String,
    ) -> ProtocolError {
        self.fail_with(
            "propertyNames",
            message,
            json!({
                "instancePath": self.instance_path(),
                "instance": name,
                "params": params,
                "keyword": keyword,
                "propertyName": "",
            }),
            "",
        )
    }

    /// `name`, a key of the object in hand, of `minimum` to `maximum` characters.
    fn name_of_length(&self, name: &str, minimum: usize, maximum: usize) -> Checked {
        let length = name.chars().count();
        if length < minimum {
            return Err(self.name_error(
                name,
                "minLength",
                json!({ "minLength": minimum }),
                format!("\"{name}\" is shorter than {minimum} characters"),
            ));
        }
        if length > maximum {
            return Err(self.name_error(
                name,
                "maxLength",
                json!({ "maxLength": maximum }),
                format!("\"{name}\" is longer than {maximum} characters"),
            ));
        }
        Ok(())
    }

    /// `name`, a key of the object in hand, matching `pattern`, which `matches` says.
    fn name_matching(&self, name: &str, pattern: &str, matches: bool) -> Checked {
        if matches {
            return Ok(());
        }
        Err(self.name_error(
            name,
            "pattern",
            json!({ "pattern": pattern }),
            format!("\"{name}\" does not match \"{pattern}\""),
        ))
    }

    /// The error of a value no branch of a choice admits.
    fn no_branch(&self, value: &JsonValue) -> ProtocolError {
        self.fail(
            "anyOf",
            format!("{value} is not valid under any of the given schemas"),
        )
    }

    /// A string of 1 to 256 characters that `admits`.
    fn short_string_admitted(&self, value: &JsonValue, admits: impl Fn(&str) -> bool) -> bool {
        value
            .as_str()
            .is_some_and(|text| (1..=256).contains(&text.chars().count()) && admits(text))
    }
}

/// The keys of `map` outside `allowed`.
fn unexpected_keys<'m>(map: &'m JsonMap<String, JsonValue>, allowed: &[&str]) -> Vec<&'m String> {
    map.keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .collect()
}

/// The keys of `first` followed by those of `then`, as one list, for a check that admits the
/// keys of an earlier list and those a later protocol version adds to it. `N` must be the
/// length of both together.
const fn concatenated<const A: usize, const B: usize, const N: usize>(
    first: [&'static str; A],
    then: [&'static str; B],
) -> [&'static str; N] {
    assert!(
        A + B == N,
        "a concatenated list is as long as its parts together"
    );
    let mut keys = [""; N];
    let mut index = 0;
    while index < A {
        keys[index] = first[index];
        index += 1;
    }
    while index < N {
        keys[index] = then[index - A];
        index += 1;
    }
    keys
}

/// Whether `number` is an integer as the meta-schema check read one: unsigned, signed, or
/// a float with no fractional part.
pub(super) fn is_integer(number: &JsonNumber) -> bool {
    number.is_u64() || number.is_i64() || number.as_f64().is_some_and(|number| number.fract() == 0.)
}

/// Whether `number` is below `limit`, exactly across its integer and float readings.
pub(super) fn number_below(number: &JsonNumber, limit: i64) -> bool {
    if let Some(number) = number.as_u64() {
        NumCmp::num_lt(number, limit)
    } else if let Some(number) = number.as_i64() {
        NumCmp::num_lt(number, limit)
    } else {
        NumCmp::num_lt(number.as_f64().unwrap_or(f64::NAN), limit)
    }
}

/// Whether `number` is above `limit`, exactly across its integer and float readings.
pub(super) fn number_above(number: &JsonNumber, limit: i64) -> bool {
    if let Some(number) = number.as_u64() {
        NumCmp::num_gt(number, limit)
    } else if let Some(number) = number.as_i64() {
        NumCmp::num_gt(number, limit)
    } else {
        NumCmp::num_gt(number.as_f64().unwrap_or(f64::NAN), limit)
    }
}
