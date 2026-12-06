//! What compiling a schema refused, through protocol version 14: the JSON Schema validator
//! of those versions compiled a schema as draft 2020-12 before it checked anything against it,
//! with format checks on and an unknown format refused, every `pattern` and
//! `patternProperties` name compiled under the regex size limit it was given, and `byteArray`
//! a keyword of its own admitting any value.
//!
//! [`Compile::schema`] repeats each refusal of that compile:
//! - an `$id` at the root must be an absolute URL, which becomes the base URI of the schema
//!   ([`ROOT_URL`] without one);
//! - every object of the schema with an `$id`, outside an `enum` or a `const`, is named by that
//!   `$id` joined to the base URI of the object holding it, which must make a URL;
//! - every schema the compile reaches, from the root down the keywords holding schemas, is an
//!   object or a boolean, and each draft 2020-12 keyword it holds has a value the compile
//!   builds ([`Compile::keyword`] states each);
//! - an `unevaluatedProperties` other than `true` also compiles what its object's other
//!   keywords hold, and follows that object's `$ref`, resolved as the validator resolved one
//!   ([`View::resolve`]): within the schema or a schema it names, or within one of the
//!   meta-schemas the validator held ([`STORED_META_SCHEMAS`]); a reference followed back to a
//!   place it is already compiling with the same schemas is refused.
//!
//! Any other `$ref` was compiled when a value first reached it, so here it is only read as a
//! URL.

use super::patterns::Patterns;
use super::unique::unique_as_the_meta_schema_check_compared;
use percent_encoding::percent_decode_str;
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::OnceLock;
use url::Url;

/// The base URI of a schema without an `$id` at its root, and the URL a reference reaches the
/// root by.
pub(super) const ROOT_URL: &str = "json-schema:///";

/// The scheme of [`ROOT_URL`]. A schema whose base URI has it is compiled under [`ROOT_URL`]
/// itself ([`compilation_base`]).
const ROOT_SCHEME: &str = "json-schema";

/// The formats the validator checked under draft 2020-12, the only ones a schema may name.
pub(super) const KNOWN_FORMATS: [&str; 10] = [
    "date",
    "date-time",
    "email",
    "hostname",
    "idn-email",
    "ipv4",
    "ipv6",
    "regex",
    "time",
    "uri",
];

/// The JSON types `type` may name.
const JSON_TYPES: [&str; 7] = [
    "array", "boolean", "integer", "null", "number", "object", "string",
];

/// The meta-schemas the validator held, by the URL a reference resolves them by.
const STORED_META_SCHEMAS: [(&str, &str); 11] = [
    (
        "http://json-schema.org/draft-04/schema",
        include_str!("../../../../../schema/meta_schemas/draft4.json"),
    ),
    (
        "http://json-schema.org/draft-06/schema",
        include_str!("../../../../../schema/meta_schemas/draft6.json"),
    ),
    (
        "http://json-schema.org/draft-07/schema",
        include_str!("../../../../../schema/meta_schemas/draft7.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/schema",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/schema.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/core",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/core.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/applicator",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/applicator.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/unevaluated",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/unevaluated.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/validation",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/validation.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/meta-data",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/meta-data.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/format-annotation",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/format-annotation.json"),
    ),
    (
        "https://json-schema.org/draft/2020-12/meta/content",
        include_str!("../../../../../schema/meta_schemas/draft2020-12/meta/content.json"),
    ),
];

/// The stored meta-schema at `url`, parsed once.
fn stored_meta_schema(url: &str) -> Option<&'static JsonValue> {
    static PARSED: OnceLock<Vec<(&'static str, JsonValue)>> = OnceLock::new();
    PARSED
        .get_or_init(|| {
            STORED_META_SCHEMAS
                .iter()
                .filter_map(|(url, text)| Some((*url, serde_json::from_str(text).ok()?)))
                .collect()
        })
        .iter()
        .find(|(stored, _)| *stored == url)
        .map(|(_, schema)| schema)
}

/// Why the compile refused a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    /// The keyword the refusal is reported under.
    pub(crate) keyword: &'static str,
    pub(crate) message: String,
}

impl Refusal {
    pub(super) fn new(keyword: &'static str, message: impl Into<String>) -> Self {
        Self {
            keyword,
            message: message.into(),
        }
    }

    fn url(reference: &str, error: impl fmt::Display) -> Self {
        Self::new("$ref", format!("\"{reference}\" is not a URL: {error}"))
    }
}

pub(super) type Compiled = Result<(), Refusal>;

/// The base URI a schema whose base URI is `url` is compiled under, which a reference made in it
/// is read against: `url`, or [`ROOT_URL`] where `url` has the root's scheme, as a relative `$id`
/// beneath the root gives it. Naming a schema by its `$id` keeps the URL as joined.
pub(super) fn compilation_base(url: Url) -> Result<Url, Refusal> {
    if url.scheme() == ROOT_SCHEME {
        root_url()
    } else {
        Ok(url)
    }
}

fn root_url() -> Result<Url, Refusal> {
    Url::parse(ROOT_URL).map_err(|error| Refusal::url(ROOT_URL, error))
}

/// The `$id` of `value`, when it is an object naming one as a string.
pub(super) fn id_of(value: &JsonValue) -> Option<&str> {
    value.as_object()?.get("$id")?.as_str()
}

/// The base URI of the schema `value` held under `base`: `base`, or the `$id` of `value`
/// joined to it, as a schema naming one is compiled.
pub(super) fn base_of(value: &JsonValue, base: &Url) -> Result<Option<Url>, Refusal> {
    match id_of(value) {
        Some(id) => {
            compilation_base(base.join(id).map_err(|error| Refusal::url(id, error))?).map(Some)
        }
        None => Ok(None),
    }
}

/// A schema with the objects it names, as a reference made in it is resolved.
pub(super) struct View<'a> {
    pub(super) root: &'a JsonValue,
    /// The base URI of the root: its `$id`, or [`ROOT_URL`].
    scope: Url,
    /// Every object of the schema named by an `$id`, by the URL it is named by.
    named: HashMap<String, &'a JsonValue>,
}

impl<'a> View<'a> {
    /// The view of `root`: refuses an `$id` that makes no URL.
    pub(super) fn new(root: &'a JsonValue) -> Result<Self, Refusal> {
        let scope = match id_of(root) {
            Some(id) => Url::parse(id).map_err(|error| Refusal::url(id, error))?,
            None => root_url()?,
        };
        let mut named = HashMap::new();
        name_objects(root, &scope, &mut named)?;
        Ok(Self { root, scope, named })
    }

    /// The base URI the root is compiled under.
    pub(super) fn root_base(&self) -> Result<Url, Refusal> {
        compilation_base(self.scope.clone())
    }

    /// The schema `url` names, and its base URI: the object named by the whole URL, or the
    /// value its fragment, a JSON pointer, reaches in the document the URL without its
    /// fragment names (the root, an object of the schema named by it, or a stored
    /// meta-schema), whose base URI joins the `$id`s the pointer passes after the document's
    /// own.
    pub(super) fn resolve(
        &self,
        url: &Url,
        reference: &str,
    ) -> Result<(Url, &'a JsonValue), Refusal> {
        let mut resource = url.clone();
        resource.set_fragment(None);
        let fragment = percent_decode_str(url.fragment().unwrap_or(""))
            .decode_utf8()
            .map_err(|error| Refusal::url(reference, error))?;
        if let Some(&named) = self.named.get(url.as_str()) {
            return Ok((resource, named));
        }
        let document = if resource.as_str() == ROOT_URL {
            self.root
        } else if let Some(&named) = self.named.get(resource.as_str()) {
            named
        } else if let Some(stored) = stored_meta_schema(resource.as_str()) {
            stored
        } else {
            return Err(Refusal::new(
                "$ref",
                format!("\"{reference}\" names no schema"),
            ));
        };
        if fragment.is_empty() {
            return Ok((resource, document));
        }
        let (folders, target) = follow_pointer(document, &fragment)
            .ok_or_else(|| Refusal::new("$ref", format!("\"{reference}\" reaches no value")))?;
        let mut scope = resource;
        for folder in folders.iter().skip(1) {
            scope = scope
                .join(folder)
                .map_err(|error| Refusal::url(folder, error))?;
        }
        Ok((scope, target))
    }
}

/// Names each object of `value` holding an `$id`, outside an `enum` or a `const`, by that
/// `$id` joined to `base`, the base URI of the object holding it (an empty fragment dropped);
/// a later object named alike replaces an earlier one.
fn name_objects<'a>(
    value: &'a JsonValue,
    base: &Url,
    named: &mut HashMap<String, &'a JsonValue>,
) -> Compiled {
    match value {
        JsonValue::Object(map) => {
            let joined;
            let base = match id_of(value) {
                Some(id) => {
                    let mut url = base.join(id).map_err(|error| Refusal::url(id, error))?;
                    if url.fragment() == Some("") {
                        url.set_fragment(None);
                    }
                    named.insert(url.to_string(), value);
                    joined = url;
                    &joined
                }
                None => base,
            };
            for (key, member) in map {
                if key != "enum" && key != "const" {
                    name_objects(member, base, named)?;
                }
            }
            Ok(())
        }
        JsonValue::Array(items) => items
            .iter()
            .try_for_each(|item| name_objects(item, base, named)),
        _ => Ok(()),
    }
}

/// The compile of a schema, or of a schema a reference in it reaches.
pub(super) struct Compile<'v, 'a> {
    view: &'v View<'a>,
    /// The patterns compiled, kept for the values that reach them.
    patterns: &'v Patterns,
    /// The places an `unevaluatedProperties` is being compiled at through a followed
    /// reference: the object, the schema of its unevaluated properties and its base URI.
    following: Vec<(*const JsonValue, *const JsonValue, String)>,
    /// The schemas compiled, with the base URI they were compiled under: a schema reached
    /// again the same way compiles as it did, so it is not walked again.
    compiled: HashSet<(*const JsonValue, String)>,
    /// The objects compiled for their unevaluated properties, with the schema of those and the
    /// base URI, likewise.
    compiled_unevaluated: HashSet<(*const JsonValue, *const JsonValue, String)>,
}

impl<'v, 'a> Compile<'v, 'a> {
    pub(super) fn new(view: &'v View<'a>, patterns: &'v Patterns) -> Self {
        Self {
            view,
            patterns,
            following: Vec::new(),
            compiled: HashSet::new(),
            compiled_unevaluated: HashSet::new(),
        }
    }

    /// A schema, under the base URI `base` of the object holding it.
    pub(super) fn schema(&mut self, value: &'a JsonValue, base: &Url) -> Compiled {
        match value {
            JsonValue::Bool(_) => Ok(()),
            JsonValue::Object(map) => {
                let place = (value as *const JsonValue, base.as_str().to_string());
                if self.compiled.contains(&place) {
                    return Ok(());
                }
                let joined = base_of(value, base)?;
                let base = joined.as_ref().unwrap_or(base);
                for (keyword, member) in map {
                    self.keyword(map, keyword, member, base)?;
                }
                self.compiled.insert(place);
                Ok(())
            }
            _ => Err(Refusal::new(
                "type",
                format!("{value} is a schema, which is an object or a boolean"),
            )),
        }
    }

    /// A keyword of the object `parent`, whose base URI is `base`: what the compile needs of
    /// each draft 2020-12 keyword it builds. A keyword it does not build, `byteArray` among
    /// them, needs nothing.
    fn keyword(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: &Url,
    ) -> Compiled {
        match keyword {
            "$ref" => {
                let reference = string(keyword, value)?;
                base.join(reference)
                    .map(drop)
                    .map_err(|error| Refusal::url(reference, error))
            }
            // Beside an `items` list, a schema object is compiled; beside a schema or a
            // boolean, nothing is; beside any other `items`, it is refused
            "additionalItems" => match parent.get("items") {
                Some(JsonValue::Array(_)) if value.is_object() => self.schema(value, base),
                Some(JsonValue::Object(_) | JsonValue::Array(_) | JsonValue::Bool(_)) | None => {
                    Ok(())
                }
                Some(items) => Err(Refusal::new(
                    "additionalItems",
                    format!("{items} beside additionalItems is not a schema or a list"),
                )),
            },
            "additionalProperties" => {
                if value.is_boolean() {
                    Ok(())
                } else {
                    self.schema(value, base)
                }
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                for item in array(keyword, value)? {
                    self.schema(item, base)?;
                }
                Ok(())
            }
            "contains" => {
                for bound in ["minContains", "maxContains"] {
                    if let Some(count) = parent.get(bound) {
                        non_negative_integer(bound, count)?;
                    }
                }
                self.schema(value, base)
            }
            "dependencies" => {
                for member in object(keyword, value)?.values() {
                    match member {
                        JsonValue::Array(_) => names(keyword, member)?,
                        _ => self.schema(member, base)?,
                    }
                }
                Ok(())
            }
            "dependentRequired" => {
                for member in object(keyword, value)?.values() {
                    let items = array(keyword, member)?;
                    if !unique_as_the_meta_schema_check_compared(items) {
                        return Err(Refusal::new(
                            "uniqueItems",
                            format!("{member} names a property twice"),
                        ));
                    }
                    names(keyword, member)?;
                }
                Ok(())
            }
            "dependentSchemas" => {
                for member in object(keyword, value)?.values() {
                    self.schema(member, base)?;
                }
                Ok(())
            }
            "enum" => array(keyword, value).map(drop),
            "exclusiveMaximum" | "exclusiveMinimum" | "maximum" | "minimum" | "multipleOf" => {
                if value.is_number() {
                    Ok(())
                } else {
                    Err(Refusal::new(
                        "type",
                        format!("{keyword} {value} is not a number"),
                    ))
                }
            }
            "format" => {
                let format = string(keyword, value)?;
                if KNOWN_FORMATS.contains(&format) {
                    Ok(())
                } else {
                    Err(Refusal::new(
                        "format",
                        format!("\"{format}\" is not a known format"),
                    ))
                }
            }
            // Compiled with a `then` or an `else`, and those with it
            "if" => {
                let branches: Vec<&'a JsonValue> = ["then", "else"]
                    .iter()
                    .filter_map(|branch| parent.get(*branch))
                    .collect();
                if !branches.is_empty() {
                    self.schema(value, base)?;
                    for branch in branches {
                        self.schema(branch, base)?;
                    }
                }
                Ok(())
            }
            "items" => match value {
                JsonValue::Array(items) => {
                    for item in items {
                        self.schema(item, base)?;
                    }
                    Ok(())
                }
                JsonValue::Object(_) | JsonValue::Bool(false) => self.schema(value, base),
                _ => Ok(()),
            },
            "maxItems" | "maxLength" | "maxProperties" | "minItems" | "minLength"
            | "minProperties" => non_negative_integer(keyword, value),
            "not" => self.schema(value, base),
            "pattern" => {
                let pattern = string(keyword, value)?;
                if self.patterns.converted(pattern).is_some() {
                    Ok(())
                } else {
                    Err(Refusal::new(
                        "format",
                        format!("\"{pattern}\" is not a \"regex\""),
                    ))
                }
            }
            "patternProperties" => self.pattern_properties(value, base),
            "properties" => self.properties(value, base),
            "propertyNames" => match value {
                JsonValue::Object(_) => self.schema(value, base),
                _ => Ok(()),
            },
            "required" => names(keyword, value),
            "type" => {
                let known = match value {
                    JsonValue::String(name) => JSON_TYPES.contains(&name.as_str()),
                    JsonValue::Array(items) => items
                        .iter()
                        .all(|item| item.as_str().is_some_and(|name| JSON_TYPES.contains(&name))),
                    _ => false,
                };
                if known {
                    Ok(())
                } else {
                    Err(Refusal::new(
                        "type",
                        format!("{value} is not a JSON type or a list of them"),
                    ))
                }
            }
            "unevaluatedProperties" => {
                if value == &JsonValue::Bool(true) {
                    Ok(())
                } else {
                    self.unevaluated(parent, value, base)
                }
            }
            _ => Ok(()),
        }
    }

    /// `properties`: a map of schemas.
    fn properties(&mut self, value: &'a JsonValue, base: &Url) -> Compiled {
        for member in object("properties", value)?.values() {
            self.schema(member, base)?;
        }
        Ok(())
    }

    /// `patternProperties`: a map of schemas, each named by a pattern compiling as written
    /// under the regex size limit.
    fn pattern_properties(&mut self, value: &'a JsonValue, base: &Url) -> Compiled {
        for (pattern, member) in object("patternProperties", value)? {
            if self.patterns.as_written(pattern).is_none() {
                return Err(Refusal::new(
                    "format",
                    format!("\"{pattern}\" is not a \"regex\""),
                ));
            }
            self.schema(member, base)?;
        }
        Ok(())
    }

    /// An `unevaluatedProperties` of `parent`, whose schema is `unevaluated`: that schema, and
    /// the schemas of the keywords of `parent` that evaluate a property, each object among
    /// them compiled for its own unevaluated properties in turn, with `unevaluated` where it
    /// names none.
    fn unevaluated(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: &Url,
    ) -> Compiled {
        let place = (
            parent as *const JsonMap<String, JsonValue> as *const JsonValue,
            unevaluated as *const JsonValue,
            base.as_str().to_string(),
        );
        if self.compiled_unevaluated.contains(&place) {
            return Ok(());
        }
        if !unevaluated.is_boolean() {
            self.schema(unevaluated, base)?;
        }
        if let Some(additional) = parent.get("additionalProperties") {
            if !additional.is_boolean() {
                self.schema(additional, base)?;
            }
        }
        if let Some(properties) = parent.get("properties") {
            self.properties(properties, base)?;
        }
        if let Some(patterns) = parent.get("patternProperties") {
            self.pattern_properties(patterns, base)?;
        }
        if let Some(condition) = parent.get("if") {
            self.schema(condition, base)?;
            for branch in [Some(condition), parent.get("then"), parent.get("else")] {
                if let Some(branch) = branch.and_then(JsonValue::as_object) {
                    self.unevaluated(branch, of_unevaluated(branch, unevaluated), base)?;
                }
            }
        }
        if let Some(dependent) = parent.get("dependentSchemas") {
            for member in object("dependentSchemas", dependent)?.values() {
                let member = member.as_object().ok_or_else(|| {
                    Refusal::new("dependentSchemas", format!("{member} is not an object"))
                })?;
                self.unevaluated(member, of_unevaluated(member, unevaluated), base)?;
            }
        }
        if let Some(reference) = parent.get("$ref") {
            let reference = string("$ref", reference)?;
            let url = base
                .join(reference)
                .map_err(|error| Refusal::url(reference, error))?;
            let (scope, resolved) = self.view.resolve(&url, reference)?;
            let scope = compilation_base(scope)?;
            if let Some(target) = resolved.as_object() {
                let target_unevaluated = of_unevaluated(target, unevaluated);
                let place = (
                    resolved as *const JsonValue,
                    target_unevaluated as *const JsonValue,
                    scope.to_string(),
                );
                if self.following.contains(&place) {
                    return Err(Refusal::new(
                        "$ref",
                        format!(
                            "\"{reference}\" leads back to a schema its unevaluated properties \
                             are being compiled at"
                        ),
                    ));
                }
                self.following.push(place);
                let compiled = self.unevaluated(target, target_unevaluated, &scope);
                self.following.pop();
                compiled?;
            }
        }
        for combinator in ["allOf", "anyOf", "oneOf"] {
            if let Some(JsonValue::Array(items)) = parent.get(combinator) {
                for item in items {
                    if let Some(member) = item.as_object() {
                        self.schema(item, base)?;
                        self.unevaluated(member, of_unevaluated(member, unevaluated), base)?;
                    }
                }
            }
        }
        self.compiled_unevaluated.insert(place);
        Ok(())
    }
}

/// Whether the `additionalProperties` of `parent` stands for its `properties` and
/// `patternProperties` too: when it is `false` or a schema object, the validator checked all
/// three as one keyword, and built nothing for the other two.
pub(super) fn stands_for_its_properties(parent: &JsonMap<String, JsonValue>) -> bool {
    matches!(
        parent.get("additionalProperties"),
        Some(JsonValue::Bool(false) | JsonValue::Object(_))
    )
}

/// The schema of the unevaluated properties of `member`: its own, or `unevaluated`, that of
/// the object holding it.
pub(super) fn of_unevaluated<'a>(
    member: &'a JsonMap<String, JsonValue>,
    unevaluated: &'a JsonValue,
) -> &'a JsonValue {
    member.get("unevaluatedProperties").unwrap_or(unevaluated)
}

/// The value the JSON pointer `pointer` reaches in `document`, with the `$id` of each object
/// it passes through on the way, the document's own first. A pointer must start with `/`; in
/// each segment `~1` is `/` and `~0` is `~`, and an array index has no sign or leading zero.
fn follow_pointer<'v>(
    document: &'v JsonValue,
    pointer: &str,
) -> Option<(Vec<&'v str>, &'v JsonValue)> {
    if !pointer.starts_with('/') {
        return None;
    }
    let mut target = document;
    let mut folders = Vec::new();
    for segment in pointer.split('/').skip(1) {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        target = match target {
            JsonValue::Object(map) => {
                if let Some(id) = id_of(target) {
                    folders.push(id);
                }
                map.get(&segment)?
            }
            JsonValue::Array(items) => {
                let unsigned =
                    !segment.starts_with('+') && !(segment.starts_with('0') && segment.len() != 1);
                if !unsigned {
                    return None;
                }
                items.get(segment.parse::<usize>().ok()?)?
            }
            _ => return None,
        };
    }
    Some((folders, target))
}

fn string<'v>(keyword: &str, value: &'v JsonValue) -> Result<&'v str, Refusal> {
    value
        .as_str()
        .ok_or_else(|| Refusal::new("type", format!("{keyword} {value} is not a string")))
}

fn array<'v>(keyword: &str, value: &'v JsonValue) -> Result<&'v Vec<JsonValue>, Refusal> {
    value
        .as_array()
        .ok_or_else(|| Refusal::new("type", format!("{keyword} {value} is not an array")))
}

fn object<'v>(
    keyword: &str,
    value: &'v JsonValue,
) -> Result<&'v JsonMap<String, JsonValue>, Refusal> {
    value
        .as_object()
        .ok_or_else(|| Refusal::new("type", format!("{keyword} {value} is not an object")))
}

/// A count: an unsigned integer, not a float.
fn non_negative_integer(keyword: &str, value: &JsonValue) -> Compiled {
    if value.as_u64().is_some() {
        Ok(())
    } else {
        Err(Refusal::new(
            "type",
            format!("{keyword} {value} is not an unsigned integer"),
        ))
    }
}

/// A list of property names: an array of strings.
fn names(keyword: &str, value: &JsonValue) -> Compiled {
    if array(keyword, value)?.iter().all(JsonValue::is_string) {
        Ok(())
    } else {
        Err(Refusal::new(
            "type",
            format!("{keyword} {value} holds a name that is not a string"),
        ))
    }
}
