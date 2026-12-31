//! What a network's history asked of the schema checks of protocol versions 1 to 14: which
//! JSON Schema keywords its document types hold where a validator reads them, and what the
//! rules of protocol version 15 make of the same document types and documents.
//!
//! A keyword is counted where the validator of those versions reads a schema: from the root of
//! a document type's schema, enriched as a document is held to it, down the keywords that hold
//! schemas and through each `$ref`. A property, a definition or an `enum` member that has a
//! keyword's name is not one, and is tallied apart ([`Found::elsewhere`]), as is a keyword in a
//! `$defs` entry no `$ref` reaches ([`Found::unreached`]), which only registration reads.

use super::{registration_outcome, Outcome, Verdict};
use crate::consensus::codes::ErrorWithCode;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::schema::legacy_schema::LegacySchema;
use crate::data_contract::document_type::schema::validation_schema::{
    validated_schema, DocumentSchemaValidator,
};
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::identifier::Identifier;
use crate::platform_value::Value;
use crate::version::PlatformVersion;
use percent_encoding::percent_decode_str;
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The protocol version whose rules the history is held to beside its own.
const NATIVE_PROTOCOL_VERSION: u32 = 15;

/// The keywords that combine schemas, or apply one by a name's pattern or by what other
/// schemas left: the validator of protocol version 15 has none of them.
const COMBINING: [&str; 7] = [
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "patternProperties",
    "unevaluatedProperties",
];

/// The other keywords the validator of protocol versions 1 to 14 built, with Platform's own
/// `byteArray`, and `$id`, which constrains nothing and names what a `$ref` reaches.
const OTHERS: [&str; 34] = [
    "$id",
    "$ref",
    "additionalItems",
    "additionalProperties",
    "byteArray",
    "const",
    "contains",
    "dependencies",
    "dependentRequired",
    "dependentSchemas",
    "else",
    "enum",
    "exclusiveMaximum",
    "exclusiveMinimum",
    "format",
    "items",
    "maxContains",
    "maxItems",
    "maxLength",
    "maxProperties",
    "maximum",
    "minContains",
    "minItems",
    "minLength",
    "minProperties",
    "minimum",
    "multipleOf",
    "pattern",
    "prefixItems",
    "properties",
    "propertyNames",
    "required",
    "then",
    "type",
];

/// The name of `key` when it is a keyword counted.
fn keyword(key: &str) -> Option<&'static str> {
    let named = |name: &&&'static str| **name == key;
    COMBINING
        .iter()
        .find(named)
        .or_else(|| OTHERS.iter().find(named))
        .or_else(|| (key == "uniqueItems").then_some(&"uniqueItems"))
        .copied()
}

/// How often each keyword stands in one document type's schema, by where it stands.
#[derive(Default, Debug, PartialEq, Eq)]
struct Found {
    /// As a keyword of a schema the validator reads.
    read: BTreeMap<&'static str, u64>,
    /// As a keyword of a `$defs` entry no `$ref` reaches.
    unreached: BTreeMap<&'static str, u64>,
    /// As any other key: a property's name, or one inside a value.
    elsewhere: BTreeMap<&'static str, u64>,
    /// What the validator may read otherwise than the census did, so that the counts may miss
    /// a keyword: any of it fails the test that counts.
    unsure: BTreeSet<String>,
}

impl Found {
    fn in_schema(root: &JsonValue) -> Found {
        let mut found = Found::default();
        let mut walk = Walk {
            root,
            seen: HashSet::new(),
            unsure: BTreeSet::new(),
            lone_if: false,
        };
        walk.schemas(vec![root], &mut found.read);
        // An `$id` can lead a `$ref` elsewhere than its pointer does
        if found.read.contains_key("$id") {
            walk.unsure.insert("an $id names a schema".to_string());
        }
        // An `unevaluatedProperties` reads the `if` of its object, and of the objects beside
        // it, with no branch too
        if walk.lone_if && found.read.contains_key("unevaluatedProperties") {
            walk.unsure
                .insert("an if with no branch, and an unevaluatedProperties".to_string());
        }
        // What only an unreached definition holds is read by no document
        found.unsure = std::mem::take(&mut walk.unsure);
        if let Some(definitions) = root.get("$defs") {
            // Those already read are not read again
            walk.schemas(values(definitions), &mut found.unreached);
        }
        let mut everywhere = BTreeMap::new();
        keys(root, &mut everywhere);
        for (name, count) in everywhere {
            let as_keyword = [&found.read, &found.unreached]
                .iter()
                .filter_map(|places| places.get(name))
                .sum::<u64>();
            if count > as_keyword {
                found.elsewhere.insert(name, count - as_keyword);
            }
        }
        found
    }

    fn combining<'c>(
        counts: &'c BTreeMap<&'static str, u64>,
    ) -> impl Iterator<Item = &'static str> + 'c {
        COMBINING
            .into_iter()
            .filter(|name| counts.contains_key(name))
    }
}

/// Counts every key of `value`, at any depth, that has a keyword's name.
fn keys(value: &JsonValue, counts: &mut BTreeMap<&'static str, u64>) {
    match value {
        JsonValue::Object(map) => map.iter().for_each(|(key, member)| {
            if let Some(name) = keyword(key) {
                *counts.entry(name).or_default() += 1;
            }
            keys(member, counts);
        }),
        JsonValue::Array(items) => items.iter().for_each(|item| keys(item, counts)),
        _ => {}
    }
}

/// The keys under which a key named `name` stands in `root` outside every schema: each is a
/// keyword whose value holds no schema (`refersTo`, `propertyConstraints`, `enum`), or
/// `names in` a map of schemas (`properties`, `$defs`), where it names one.
fn standing_under(root: &JsonValue, name: &str) -> String {
    let mut under = BTreeSet::new();
    let mut next = vec![root];
    while let Some(schema) = next.pop() {
        let Some(parent) = schema.as_object() else {
            continue;
        };
        for (key, member) in parent {
            let maps_names = key == "$defs" || holds_named_schemas(key);
            if maps_names && member.get(name).is_some() {
                under.insert(format!("names in {key}"));
            }
            let schemas = if maps_names {
                values(member)
            } else {
                held(parent, key, member)
            };
            let mut counts = BTreeMap::new();
            if schemas.is_empty() {
                keys(member, &mut counts);
            }
            if counts.contains_key(name) {
                under.insert(key.clone());
            }
            next.extend(schemas);
        }
    }
    under.into_iter().collect::<Vec<_>>().join(" and ")
}

/// Whether the keyword `key` holds a map of schemas by a name each.
fn holds_named_schemas(key: &str) -> bool {
    matches!(
        key,
        "properties" | "patternProperties" | "dependentSchemas" | "dependencies"
    )
}

/// A walk of the schemas a validator reads in `root`, each once.
struct Walk<'a> {
    root: &'a JsonValue,
    seen: HashSet<*const JsonValue>,
    /// The `$ref`s that reach no schema the census finds.
    unsure: BTreeSet<String>,
    /// Whether an `if` has neither branch, which is read only for an `unevaluatedProperties`.
    lone_if: bool,
}

impl<'a> Walk<'a> {
    fn schemas(&mut self, mut next: Vec<&'a JsonValue>, counts: &mut BTreeMap<&'static str, u64>) {
        while let Some(schema) = next.pop() {
            let Some(map) = schema.as_object() else {
                continue;
            };
            if !self.seen.insert(schema as *const JsonValue) {
                continue;
            }
            for (key, member) in map {
                if !read_beside(map, key) {
                    self.lone_if |= key == "if";
                    continue;
                }
                if let Some(name) = keyword(key) {
                    *counts.entry(name).or_default() += 1;
                }
                if key == "$ref" {
                    let target = pointed_at(self.root, member);
                    match target {
                        Some(target) => next.push(target),
                        None => {
                            self.unsure
                                .insert(format!("$ref {member} reaches no schema"));
                        }
                    }
                }
                next.extend(held(map, key, member));
            }
        }
    }
}

/// Whether the keyword `key` is read beside the others of `schema`: some are only with
/// another.
fn read_beside(schema: &JsonMap<String, JsonValue>, key: &str) -> bool {
    match key {
        "if" => schema.contains_key("then") || schema.contains_key("else"),
        "then" | "else" => schema.contains_key("if"),
        "minContains" | "maxContains" => schema.contains_key("contains"),
        "additionalItems" => schema.get("items").is_some_and(JsonValue::is_array),
        _ => true,
    }
}

/// The value `reference` reaches in `root`: a JSON pointer in the fragment of a URI, so
/// percent-encoded. `None` for a reference of another form, which an `$id` would resolve: the
/// census does not follow those, and says that it did not ([`Census::not_read_whole`]).
fn pointed_at<'a>(root: &'a JsonValue, reference: &JsonValue) -> Option<&'a JsonValue> {
    let fragment = reference.as_str()?.strip_prefix('#')?;
    let pointer = percent_decode_str(fragment).decode_utf8().ok()?;
    root.pointer(&pointer)
}

/// The members of a map.
fn values(map: &JsonValue) -> Vec<&JsonValue> {
    map.as_object()
        .into_iter()
        .flat_map(JsonMap::values)
        .collect()
}

/// The schemas the keyword `key` of `parent`, whose value is `member`, holds.
fn held<'a>(
    parent: &'a JsonMap<String, JsonValue>,
    key: &str,
    member: &'a JsonValue,
) -> Vec<&'a JsonValue> {
    match key {
        "additionalProperties" | "contains" | "not" | "propertyNames" | "unevaluatedProperties" => {
            vec![member]
        }
        "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
            member.as_array().into_iter().flatten().collect()
        }
        "items" => match member.as_array() {
            Some(items) => items.iter().collect(),
            None => vec![member],
        },
        "additionalItems" if parent.get("items").is_some_and(JsonValue::is_array) => vec![member],
        // A list among `dependencies` names properties, and is no schema to walk
        _ if holds_named_schemas(key) => values(member),
        "if" => [Some(member), parent.get("then"), parent.get("else")]
            .into_iter()
            .flatten()
            .collect(),
        _ => vec![],
    }
}

/// The schema a document of the type is held to at `platform_version`, as JSON.
fn read_schema(
    schema: &Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    platform_version: &PlatformVersion,
) -> Result<JsonValue, String> {
    validated_schema(schema, schema_defs, platform_version)
        .map_err(|error| error.to_string())?
        .try_to_validating_json()
        .map_err(|error| error.to_string())
}

/// The validator protocol version 15 builds of `root`, a document type's schema as its
/// documents are held to it, or why it builds none.
fn native_validator(root: &Value) -> Result<DocumentSchemaValidator, String> {
    let validator = DocumentSchemaValidator::try_from_root(root, native_version())
        .map_err(|error| error.to_string())?;
    validator
        .compile_patterns()
        .map_err(|error| error.to_string())?;
    Ok(validator)
}

/// Why the validator of protocol version 15 cannot be built of a document type's schema as
/// `platform_version` holds a document to it.
fn refused_by_the_native_validator(
    schema: &Value,
    schema_defs: Option<&BTreeMap<String, Value>>,
    platform_version: &PlatformVersion,
) -> Option<String> {
    validated_schema(schema, schema_defs, platform_version)
        .map_err(|error| error.to_string())
        .and_then(|root| native_validator(&root))
        .err()
}

fn said(verdict: &Verdict) -> String {
    match verdict {
        Verdict::Valid => "valid".to_string(),
        Verdict::Refused(code) => format!("refused {code}"),
        Verdict::Failed(_) => "no verdict".to_string(),
    }
}

/// How many had something, and which.
#[derive(Default)]
struct Which {
    count: u64,
    names: BTreeSet<String>,
}

impl Which {
    fn add(&mut self, name: String) {
        self.count += 1;
        self.names.insert(name);
    }

    /// The count, with the first `shown` names.
    fn described(&self, shown: usize) -> String {
        let some: Vec<&str> = self.names.iter().take(shown).map(String::as_str).collect();
        let more = self.names.len().saturating_sub(some.len());
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        format!("{} ({}{more})", self.count, some.join(", "))
    }
}

/// Contract writes, or documents, of one network, protocol version and status.
type Group = (String, u32, bool);

#[derive(Default)]
struct Writes {
    contract_writes: u64,
    contracts: BTreeSet<Identifier>,
    type_writes: u64,
    types: BTreeSet<(Identifier, String)>,
    /// Document type writes holding each keyword where the validator reads it.
    read: BTreeMap<&'static str, Which>,
    /// Document type writes holding a combining keyword in an unreached definition.
    unreached: BTreeMap<&'static str, Which>,
    /// Document type writes holding a combining keyword's name as another key, by what the
    /// key stands under ([`standing_under`]).
    elsewhere: BTreeMap<&'static str, BTreeMap<String, Which>>,
    /// Document type writes whose keywords may not all be counted, by why.
    unread: BTreeMap<String, Which>,
    /// Document type writes the validator of protocol version 15 cannot be built of.
    not_built: BTreeMap<String, Which>,
    /// Registrations by their verdict at their block and at protocol version 15.
    at_native: BTreeMap<(String, String), Which>,
    /// Those that version refuses though their block's did not, by the reason it gives.
    refused_at_native: BTreeMap<String, Which>,
}

#[derive(Default)]
struct Documents {
    documents: u64,
    /// Documents of a type holding each combining keyword where the validator reads it.
    read: BTreeMap<&'static str, Which>,
    /// Documents of a type whose keywords may not all be counted, by why.
    unread: BTreeMap<String, Which>,
    /// Documents by what their type's schema alone gives them, as their block's version and
    /// as protocol version 15 read it.
    at_native: BTreeMap<(String, String), Which>,
}

#[derive(Default)]
pub(super) struct Census {
    writes: BTreeMap<Group, Writes>,
    documents: BTreeMap<Group, Documents>,
    /// What a document of a type of a contract is held to at a protocol version: nothing where
    /// the contract has no such type, or why its schema does not read.
    held_types: HashMap<(Identifier, String, u32), Result<Option<HeldType>, String>>,
}

/// A document type's schema, as its documents are held to it at a protocol version through
/// 14 and by the rules of 15.
struct HeldType {
    combining: Vec<&'static str>,
    /// Why its keywords may not all be counted ([`Found::unsure`]).
    unsure: BTreeSet<String>,
    legacy: Result<LegacySchema, String>,
    native: Result<DocumentSchemaValidator, String>,
}

impl HeldType {
    fn of(
        contract: &DataContract,
        type_name: &str,
        platform_version: &PlatformVersion,
    ) -> Result<Option<HeldType>, String> {
        let Some(document_type) = contract.document_type_optional_for_name(type_name) else {
            return Ok(None);
        };
        let root = validated_schema(
            document_type.schema(),
            contract.schema_defs(),
            platform_version,
        )
        .map_err(|error| error.to_string())?;
        let json = root
            .try_to_validating_json()
            .map_err(|error| error.to_string())?;
        let found = Found::in_schema(&json);
        Ok(Some(HeldType {
            combining: Found::combining(&found.read).collect(),
            unsure: found.unsure,
            legacy: LegacySchema::compile(json, None).map_err(|refusal| refusal.message),
            native: native_validator(&root),
        }))
    }

    /// What the schema alone gives a document with `properties`, as the block's version and
    /// as protocol version 15 read it.
    fn verdicts(&self, properties: &Value) -> (String, String) {
        let json = match properties.try_to_validating_json() {
            Ok(json) => json,
            Err(_) => return ("no JSON form".to_string(), "no JSON form".to_string()),
        };
        let refused = |error: ConsensusError| format!("refused {}", error.code());
        let then = match &self.legacy {
            Ok(schema) => match schema.validate(&json) {
                Ok(()) => "valid".to_string(),
                Err(violation) => refused(violation.into()),
            },
            Err(_) => "schema not compiled".to_string(),
        };
        let native = match &self.native {
            Ok(validator) => match validator.validate(&json, None, None) {
                Ok(None) => "valid".to_string(),
                Ok(Some(error)) => refused(error),
                Err(error) => error.to_string(),
            },
            Err(_) => "validator not built".to_string(),
        };
        (then, native)
    }
}

impl Census {
    /// Counts a contract create or update of a block at `platform_version`, which that
    /// version's checks gave `outcome`.
    pub(super) fn contract_write(
        &mut self,
        network: &str,
        transaction: &str,
        format: &DataContractInSerializationFormat,
        succeeded: bool,
        outcome: &Outcome,
        platform_version: &PlatformVersion,
    ) {
        let id = format.id();
        if succeeded {
            self.held_types.retain(|(held, _, _), _| *held != id);
        }
        let writes = self
            .writes
            .entry((
                network.to_owned(),
                platform_version.protocol_version,
                succeeded,
            ))
            .or_default();
        writes.contract_writes += 1;
        writes.contracts.insert(id);
        for (name, schema) in format.document_schemas() {
            let what = format!("{id}.{name}");
            writes.type_writes += 1;
            writes.types.insert((id, name.clone()));
            match read_schema(schema, format.schema_defs(), platform_version) {
                Ok(root) => {
                    let found = Found::in_schema(&root);
                    for keyword in found.read.keys() {
                        writes.read.entry(keyword).or_default().add(what.clone());
                    }
                    for keyword in Found::combining(&found.unreached) {
                        let which = writes.unreached.entry(keyword).or_default();
                        which.add(what.clone());
                    }
                    for keyword in Found::combining(&found.elsewhere) {
                        let under = writes.elsewhere.entry(keyword).or_default();
                        under
                            .entry(standing_under(&root, keyword))
                            .or_default()
                            .add(what.clone());
                    }
                    for reason in found.unsure {
                        writes.unread.entry(reason).or_default().add(what.clone());
                    }
                }
                Err(error) => writes.unread.entry(error).or_default().add(what.clone()),
            }
            if let Some(reason) =
                refused_by_the_native_validator(schema, format.schema_defs(), platform_version)
            {
                writes.not_built.entry(reason).or_default().add(what);
            }
        }
        let native = registration_outcome(format, false, native_version());
        if matches!(outcome.verdict, Verdict::Valid) && !matches!(native.verdict, Verdict::Valid) {
            let built = DataContract::try_from_platform_versioned(
                format.clone(),
                true,
                &mut vec![],
                native_version(),
            );
            if let Err(error) = built {
                writes
                    .refused_at_native
                    .entry(error.to_string())
                    .or_default()
                    .add(format!("{id} in {transaction}"));
            }
        }
        writes
            .at_native
            .entry((said(&outcome.verdict), said(&native.verdict)))
            .or_default()
            .add(transaction.to_owned());
    }

    /// Counts a document's `properties` of the type `type_name` of `contract`, in a block at
    /// `platform_version`, and holds them to the type's schema alone as that version and as
    /// protocol version 15 hold a document to one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn document(
        &mut self,
        network: &str,
        transaction: &str,
        contract: &DataContract,
        type_name: &str,
        succeeded: bool,
        properties: &Value,
        platform_version: &PlatformVersion,
    ) {
        let key = (
            contract.id(),
            type_name.to_owned(),
            platform_version.protocol_version,
        );
        let held = self
            .held_types
            .entry(key)
            .or_insert_with(|| HeldType::of(contract, type_name, platform_version));
        let documents = self
            .documents
            .entry((
                network.to_owned(),
                platform_version.protocol_version,
                succeeded,
            ))
            .or_default();
        documents.documents += 1;
        let (then, native) = match held {
            Ok(Some(held)) => {
                for keyword in &held.combining {
                    let which = documents.read.entry(keyword).or_default();
                    which.add(format!("{}.{type_name}", contract.id()));
                }
                for reason in &held.unsure {
                    let which = documents.unread.entry(reason.clone()).or_default();
                    which.add(format!("{}.{type_name}", contract.id()));
                }
                held.verdicts(properties)
            }
            Ok(None) => {
                let none = "no such document type".to_string();
                (none.clone(), none)
            }
            Err(reason) => {
                let which = documents.unread.entry(reason.clone()).or_default();
                which.add(format!("{}.{type_name}", contract.id()));
                (reason.clone(), reason.clone())
            }
        };
        documents
            .at_native
            .entry((then, native))
            .or_default()
            .add(transaction.to_owned());
    }

    /// Whether the census read a contract write and a document.
    pub(super) fn read_both(&self) -> bool {
        !self.writes.is_empty() && !self.documents.is_empty()
    }

    /// The document types whose keywords the census may not have counted whole, with why.
    pub(super) fn not_read_whole(&self) -> Vec<String> {
        let of_writes = self.writes.values().flat_map(|writes| &writes.unread);
        let of_documents = self.documents.values().flat_map(|held| &held.unread);
        of_writes
            .chain(of_documents)
            .map(|(reason, which)| format!("{}: {reason}", which.described(5)))
            .collect()
    }

    pub(super) fn print(&self) {
        for ((network, version, succeeded), writes) in &self.writes {
            let status = status(*succeeded);
            eprintln!(
                "\n{network} {version} {status}: {} contract writes of {} contracts, {} document \
                 type writes of {} document types",
                writes.contract_writes,
                writes.contracts.len(),
                writes.type_writes,
                writes.types.len()
            );
            for name in COMBINING {
                let where_ = |counts: &BTreeMap<&'static str, Which>| match counts.get(name) {
                    Some(which) => which.described(usize::MAX),
                    None => "0".to_string(),
                };
                eprintln!(
                    "  {name}: read {}, in an unreached definition {}",
                    where_(&writes.read),
                    where_(&writes.unreached)
                );
                for (under, which) in writes.elsewhere.get(name).into_iter().flatten() {
                    eprintln!(
                        "  {name}: as another key under {under} {}",
                        which.described(3)
                    );
                }
            }
            let others: Vec<String> = writes
                .read
                .iter()
                .filter(|(name, _)| !COMBINING.contains(name))
                .map(|(name, which)| format!("{name} {}", which.count))
                .collect();
            eprintln!("  other keywords read: {}", others.join(", "));
            for (reason, which) in &writes.unread {
                eprintln!("  NOT READ {}: {reason}", which.described(usize::MAX));
            }
            for (reason, which) in &writes.not_built {
                eprintln!(
                    "  NOT BUILT at 15 {}: {reason}",
                    which.described(usize::MAX)
                );
            }
            print_verdicts("registrations", &writes.at_native);
            for (reason, which) in &writes.refused_at_native {
                eprintln!("  REFUSED at 15 {}: {reason}", which.described(usize::MAX));
            }
        }
        for ((network, version, succeeded), documents) in &self.documents {
            eprintln!(
                "\n{network} {version} {}: {} documents",
                status(*succeeded),
                documents.documents
            );
            for (name, which) in &documents.read {
                eprintln!(
                    "  of a type holding {name}: {}",
                    which.described(usize::MAX)
                );
            }
            print_verdicts("documents, by the schema alone,", &documents.at_native);
        }
    }
}

fn print_verdicts(what: &str, verdicts: &BTreeMap<(String, String), Which>) {
    for ((then, native), which) in verdicts {
        if then == native {
            eprintln!("  {what} {then}, and at 15: {}", which.count);
        } else {
            eprintln!(
                "  {what} {then}, but {native} at 15: {}",
                which.described(5)
            );
        }
    }
}

fn status(succeeded: bool) -> &'static str {
    if succeeded {
        "accepted"
    } else {
        "refused"
    }
}

fn native_version() -> &'static PlatformVersion {
    PlatformVersion::get(NATIVE_PROTOCOL_VERSION).expect("expected protocol version 15")
}

/// The system contracts, whose schemas no transition of the history holds: the combining
/// keywords their document types hold at each protocol version through 14, and whether the
/// validator of protocol version 15 can be built of them.
#[test]
fn should_find_no_combining_keyword_in_a_system_contract() {
    use super::{
        load_system_data_contract, SystemDataContract, LAST_CRATE_PROTOCOL_VERSION,
        SYSTEM_CONTRACTS,
    };
    use crate::system_data_contracts::absent_at;
    let mut read = 0;
    for version in 1..=LAST_CRATE_PROTOCOL_VERSION {
        let platform_version = PlatformVersion::get(version).expect("expected the version");
        for system in SystemDataContract::ALL {
            if absent_at(system, platform_version) {
                continue;
            }
            // The replay looks a document's contract up in this list
            assert!(SYSTEM_CONTRACTS.contains(&system), "{system:?}");
            let contract = load_system_data_contract(system, platform_version)
                .unwrap_or_else(|error| panic!("{system:?} at {version}: {error}"));
            assert!(!contract.document_types().is_empty(), "{system:?}");
            for (name, document_type) in contract.document_types() {
                let schema = document_type.schema();
                let root = read_schema(schema, contract.schema_defs(), platform_version)
                    .expect("expected a schema a document is held to");
                let found = Found::in_schema(&root);
                assert_eq!(
                    Found::combining(&found.read).collect::<Vec<_>>(),
                    Vec::<&str>::new(),
                    "{name} of {} at {version}",
                    contract.id()
                );
                assert_eq!(found.unsure, BTreeSet::new(), "{name} at {version}");
                assert_eq!(
                    refused_by_the_native_validator(
                        schema,
                        contract.schema_defs(),
                        platform_version
                    ),
                    None,
                    "{name} of {} at {version}",
                    contract.id()
                );
                read += 1;
            }
        }
    }
    assert!(read > 0);
}

/// A keyword is counted where a validator reads a schema, however deep and through a `$ref`,
/// and not where a property, a definition or a value has its name.
#[test]
fn should_count_a_keyword_only_where_a_schema_is_read() {
    let root = serde_json::json!({
        "type": "object",
        "properties": {
            "not": { "type": "string" },
            "if": { "type": "object", "properties": { "allOf": { "type": "integer" } } },
            "list": { "type": "array", "items": { "oneOf": [{ "not": { "type": "null" } }] } },
            "named": { "$ref": "#/$defs/reached" },
            "alone": { "if": { "anyOf": [] }, "minContains": 1 },
            "encoded": { "$ref": "#/$defs/per%63ent" },
            "value": { "enum": [{ "patternProperties": 1 }] }
        },
        "$defs": {
            "reached": { "patternProperties": { "^a": { "$ref": "#/$defs/reached" } } },
            "percent": { "if": {}, "else": { "oneOf": [] } },
            "unreached": { "unevaluatedProperties": false },
            "anyOf": { "type": "string" }
        }
    });
    let found = Found::in_schema(&root);
    let combining = |counts: &BTreeMap<&'static str, u64>| -> Vec<(&str, u64)> {
        Found::combining(counts)
            .map(|name| (name, counts[name]))
            .collect()
    };
    assert_eq!(
        combining(&found.read),
        vec![
            ("oneOf", 2),
            ("not", 1),
            ("if", 1),
            ("patternProperties", 1)
        ]
    );
    assert_eq!(found.read["else"], 1);
    // Read only beside a `contains`
    assert!(!found.read.contains_key("minContains"));
    assert_eq!(
        combining(&found.unreached),
        vec![("unevaluatedProperties", 1)]
    );
    // The properties `not`, `if` and `allOf`, the lone `if` and what it holds, the
    // definition `anyOf`, and the member of an `enum`
    assert_eq!(
        combining(&found.elsewhere),
        vec![
            ("allOf", 1),
            ("anyOf", 2),
            ("not", 1),
            ("if", 2),
            ("patternProperties", 1)
        ]
    );
    assert_eq!(found.unsure, BTreeSet::new());
    assert_eq!(standing_under(&root, "not"), "names in properties");
    assert_eq!(standing_under(&root, "allOf"), "names in properties");
    assert_eq!(standing_under(&root, "patternProperties"), "enum");
    assert_eq!(standing_under(&root, "anyOf"), "names in $defs");
}

/// A schema the validator may read otherwise than the census says so: one whose `$ref` the
/// census does not follow, one an `$id` names, and one whose `if`, with no branch, only an
/// `unevaluatedProperties` reads. Where none is read, neither is reported.
#[test]
fn should_say_where_it_may_not_have_counted_every_keyword() {
    let unsure = |schema: JsonValue| Found::in_schema(&schema).unsure.len();
    assert_eq!(unsure(serde_json::json!({ "$ref": "other#/$defs/a" })), 1);
    assert_eq!(unsure(serde_json::json!({ "$ref": "#/$defs/none" })), 1);
    assert_eq!(
        unsure(serde_json::json!({ "properties": { "a": { "$id": "named" } } })),
        1
    );
    let lone_if = serde_json::json!({ "not": { "type": "string" } });
    assert_eq!(
        unsure(serde_json::json!({ "unevaluatedProperties": false, "if": lone_if })),
        1
    );
    assert_eq!(
        unsure(serde_json::json!({
            "unevaluatedProperties": false,
            "properties": { "a": { "if": lone_if } }
        })),
        1
    );
    assert_eq!(unsure(serde_json::json!({ "if": lone_if })), 0);
    assert_eq!(
        unsure(serde_json::json!({
            "type": "object",
            "$defs": { "unused": { "$ref": "other#/$defs/a" } }
        })),
        0
    );
}
