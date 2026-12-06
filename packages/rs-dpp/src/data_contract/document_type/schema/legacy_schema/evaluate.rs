//! Whether a value follows a schema, as the JSON Schema validator of protocol versions 1 to 14
//! decided it for a schema it had compiled as draft 2020-12.
//!
//! That validator checked a value in one of two ways, and a keyword holding schemas says which
//! it checks them in ([`Mode`]). The two agree on every keyword but `byteArray`, which holds a
//! value to a list of bytes in the first and admits any value in the second, and on what an
//! `allOf` beside `unevaluatedProperties` evaluates. So a `byteArray` under `anyOf`, `oneOf`,
//! `not`, `contains` or `if` constrains nothing.

use super::compile::{
    base_of, compilation_base, of_unevaluated, stands_for_its_properties, Compile, View,
    KNOWN_FORMATS,
};
use super::patterns::Patterns;
use super::unique::unique_as_the_meta_schema_check_compared;
use crate::data_contract::document_type::schema::validation_schema::{
    equal_json, format_admits, is_multiple_of, num_gt, num_lt, validator_regex_within, Num,
    ValidatorFormat,
};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};
use url::Url;

/// How deep the check of one value goes through schemas holding schemas, and through the
/// references between them, before the value is refused. Registration holds a schema, with
/// the references it follows, to a depth of 256, so no value of a registered type is brought
/// near this: it bounds the stack a schema whose references lead back to themselves on the
/// same value would otherwise use without end.
const MAX_DEPTH: usize = 1024;

/// The way the validator checked a value against a schema: reporting what it breaks, as it
/// checked the value it was given, or only deciding whether it follows it, as `anyOf`,
/// `oneOf`, `not`, `contains` and an `if` check the schemas they hold.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    Reporting,
    Deciding,
}

/// The schemas a reference resolves to and compiles, by the reference's URL: a reference was
/// compiled when a value first reached it, and a value reaching one that does not compile
/// does not follow it.
pub(super) type References = RwLock<HashMap<String, bool>>;

/// What a value broke, for the error a client reads. None of it is what a block's results
/// hold of the refusal, which is that the value was refused.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Violation {
    /// The keyword broken.
    pub(crate) keyword: String,
    /// Where in the value, as a JSON pointer.
    pub(crate) instance_path: String,
    pub(crate) message: String,
    /// What the keyword allows or misses, where that names something.
    pub(crate) params: JsonMap<String, JsonValue>,
    /// The property a `required` misses.
    pub(crate) property_name: String,
}

impl Violation {
    pub(super) fn new(keyword: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            keyword: keyword.into(),
            instance_path: String::new(),
            message: message.into(),
            params: JsonMap::new(),
            property_name: String::new(),
        }
    }

    fn missing(name: &str) -> Self {
        let mut violation = Self::new("required", format!("\"{name}\" is a required property"));
        violation
            .params
            .insert("missingProperty".to_string(), JsonValue::from(name));
        violation.property_name = name.to_string();
        violation
    }

    fn at(mut self, path: &[Step]) -> Self {
        self.instance_path = pointer(path);
        self
    }
}

/// A step from a value to one it holds.
enum Step {
    Name(String),
    Index(usize),
}

/// The check of one value.
pub(super) struct Run<'v, 'a> {
    view: &'v View<'a>,
    patterns: &'v Patterns,
    references: &'v References,
    /// The base URIs met, a schema's being named by its place here.
    bases: Vec<Url>,
    /// What each schema decided of each value under each base URI, so that a schema reaching
    /// a value again the same way is not checked again.
    known: HashMap<(usize, usize, usize, Mode), bool>,
    depth: usize,
    /// Above zero while the value checked is one made for the check (a property's name), so
    /// that nothing is remembered of it by where it lies.
    made_for_the_check: usize,
    /// Set once the check went past [`MAX_DEPTH`]: the value is refused whatever else holds.
    too_deep: bool,
    /// Whether to note what the value breaks, and where.
    noting: bool,
    /// Above zero while a keyword's failure is not the value's (within `unevaluatedProperties`).
    not_final: usize,
    path: Vec<Step>,
    violation: Option<Violation>,
}

impl<'v, 'a> Run<'v, 'a> {
    pub(super) fn new(
        view: &'v View<'a>,
        patterns: &'v Patterns,
        references: &'v References,
        noting: bool,
    ) -> Self {
        Self {
            view,
            patterns,
            references,
            bases: Vec::new(),
            known: HashMap::new(),
            depth: 0,
            made_for_the_check: 0,
            too_deep: false,
            noting,
            not_final: 0,
            path: Vec::new(),
            violation: None,
        }
    }

    /// Whether `instance` follows the schema.
    pub(super) fn root(&mut self, instance: &JsonValue) -> bool {
        let Ok(base) = self.view.root_base() else {
            return false;
        };
        let base = self.base(base);
        let valid = self.node(self.view.root, base, instance, Mode::Reporting);
        valid && !self.too_deep
    }

    /// What the value broke, when the run noted it.
    pub(super) fn into_violation(self) -> Violation {
        if self.too_deep {
            return Violation::new(
                "$ref",
                "the schema leads a value through more schemas than a check goes through",
            );
        }
        self.violation
            .unwrap_or_else(|| Violation::new("", "the value does not follow the schema"))
    }

    /// The place of `url` among the base URIs met.
    fn base(&mut self, url: Url) -> usize {
        match self.bases.iter().position(|known| known == &url) {
            Some(place) => place,
            None => {
                self.bases.push(url);
                self.bases.len() - 1
            }
        }
    }

    /// Whether `instance` follows `schema`, held under the base URI `base`.
    fn node(
        &mut self,
        schema: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        if self.too_deep {
            return false;
        }
        let map = match schema {
            JsonValue::Bool(admits) => return *admits,
            JsonValue::Object(map) => map,
            _ => return false,
        };
        let place = (
            schema as *const JsonValue as usize,
            base,
            instance as *const JsonValue as usize,
            mode,
        );
        let remembered = self.made_for_the_check == 0;
        if remembered {
            if let Some(known) = self.known.get(&place) {
                return *known;
            }
        }
        if self.depth >= MAX_DEPTH {
            self.too_deep = true;
            return false;
        }
        self.depth += 1;
        let valid = self.keywords(schema, map, base, instance, mode);
        self.depth -= 1;
        if remembered && !self.too_deep {
            self.known.insert(place, valid);
        }
        valid
    }

    /// Whether `instance` follows every keyword of the schema object `map`.
    fn keywords(
        &mut self,
        schema: &'a JsonValue,
        map: &'a JsonMap<String, JsonValue>,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let base = match self.bases.get(base).map(|url| base_of(schema, url)) {
            Some(Ok(Some(joined))) => self.base(joined),
            Some(Ok(None)) => base,
            _ => return false,
        };
        for (keyword, value) in map {
            if !self.keyword(map, keyword, value, base, instance, mode) {
                if self.noting
                    && mode == Mode::Reporting
                    && self.not_final == 0
                    && self.violation.is_none()
                {
                    self.violation = Some(self.broken(map, keyword, value, base, instance));
                }
                return false;
            }
        }
        true
    }

    /// A member of the value checked, `step` from it, against `schema`.
    fn member(
        &mut self,
        schema: &'a JsonValue,
        base: usize,
        step: impl FnOnce() -> Step,
        member: &JsonValue,
        mode: Mode,
    ) -> bool {
        if !self.noting {
            return self.node(schema, base, member, mode);
        }
        self.path.push(step());
        let valid = self.node(schema, base, member, mode);
        self.path.pop();
        valid
    }

    /// Whether `instance` follows the keyword `keyword` of the object `parent`, as the
    /// validator built each keyword of draft 2020-12; a keyword it built nothing for admits
    /// every value.
    fn keyword(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        match keyword {
            // A list of bytes where the value is reported on; any value where it is decided
            "byteArray" => mode == Mode::Deciding || is_byte_array(instance),
            "$ref" => self.reference(value, base, instance, mode),
            // Beside an `items` list: a schema for the items past it, or `false` for none
            // past it. Beside `items: false` no value is admitted, whatever it is.
            "additionalItems" => match parent.get("items") {
                Some(JsonValue::Array(listed)) => match (value, instance) {
                    (JsonValue::Object(_), JsonValue::Array(items)) => items
                        .iter()
                        .enumerate()
                        .skip(listed.len())
                        .all(|(index, item)| {
                            self.member(value, base, || Step::Index(index), item, mode)
                        }),
                    (JsonValue::Bool(false), JsonValue::Array(items)) => {
                        items.len() <= listed.len()
                    }
                    _ => true,
                },
                Some(JsonValue::Bool(false)) => false,
                _ => true,
            },
            "additionalProperties" => {
                value == &JsonValue::Bool(true)
                    || self.additional_properties(parent, value, base, instance, mode)
            }
            "allOf" => value.as_array().is_some_and(|schemas| {
                schemas
                    .iter()
                    .all(|schema| self.node(schema, base, instance, mode))
            }),
            "anyOf" => value.as_array().is_some_and(|schemas| {
                schemas
                    .iter()
                    .any(|schema| self.node(schema, base, instance, Mode::Deciding))
            }),
            "oneOf" => value.as_array().is_some_and(|schemas| {
                let mut rest = schemas.iter();
                rest.by_ref()
                    .any(|schema| self.node(schema, base, instance, Mode::Deciding))
                    && !rest.any(|schema| self.node(schema, base, instance, Mode::Deciding))
            }),
            "not" => !self.node(value, base, instance, Mode::Deciding),
            "const" => const_admits(value, instance),
            "contains" => self.contains(parent, value, base, instance),
            // A list is the properties the named one requires; anything else a schema
            "dependencies" => self.dependent(value, base, instance, mode, true, true),
            "dependentRequired" => self.dependent(value, base, instance, mode, true, false),
            "dependentSchemas" => self.dependent(value, base, instance, mode, false, true),
            "enum" => value
                .as_array()
                .is_some_and(|allowed| allowed.iter().any(|allowed| equal_json(instance, allowed))),
            "exclusiveMaximum" => bound(value, instance, num_lt),
            "exclusiveMinimum" => bound(value, instance, num_gt),
            "maximum" => bound(value, instance, |item, limit| !num_gt(item, limit)),
            "minimum" => bound(value, instance, |item, limit| !num_lt(item, limit)),
            "format" => match (value.as_str(), instance) {
                (Some(format), JsonValue::String(text)) => {
                    format_admits_named(format, text, self.patterns.size_limit())
                }
                (Some(_), _) => true,
                (None, _) => false,
            },
            // Checked with a `then` or an `else` alone
            "if" => match (parent.get("then"), parent.get("else")) {
                (None, None) => true,
                (then, otherwise) => {
                    let branch = if self.node(value, base, instance, Mode::Deciding) {
                        then
                    } else {
                        otherwise
                    };
                    branch.is_none_or(|branch| self.node(branch, base, instance, mode))
                }
            },
            "items" => match (value, instance) {
                (JsonValue::Array(schemas), JsonValue::Array(items)) => items
                    .iter()
                    .zip(schemas)
                    .enumerate()
                    .all(|(index, (item, schema))| {
                        self.member(schema, base, || Step::Index(index), item, mode)
                    }),
                (JsonValue::Object(_) | JsonValue::Bool(false), JsonValue::Array(items)) => {
                    let prefixed = match parent.get("prefixItems") {
                        Some(JsonValue::Array(prefix)) => prefix.len(),
                        _ => 0,
                    };
                    items
                        .iter()
                        .enumerate()
                        .skip(prefixed)
                        .all(|(index, item)| {
                            self.member(value, base, || Step::Index(index), item, mode)
                        })
                }
                _ => true,
            },
            "maxItems" => count(value, instance.as_array().map(Vec::len), |size, limit| {
                size <= limit
            }),
            "minItems" => count(value, instance.as_array().map(Vec::len), |size, limit| {
                size >= limit
            }),
            "maxProperties" => count(
                value,
                instance.as_object().map(JsonMap::len),
                |size, limit| size <= limit,
            ),
            "minProperties" => count(
                value,
                instance.as_object().map(JsonMap::len),
                |size, limit| size >= limit,
            ),
            "maxLength" => count(value, characters(instance), |size, limit| size <= limit),
            "minLength" => count(value, characters(instance), |size, limit| size >= limit),
            "multipleOf" => match (value.as_f64(), instance) {
                (Some(divisor), JsonValue::Number(item)) => item
                    .as_f64()
                    .is_some_and(|item| is_multiple_of(item, divisor)),
                (Some(_), _) => true,
                (None, _) => false,
            },
            "pattern" => match (value.as_str(), instance) {
                (Some(pattern), JsonValue::String(text)) => self
                    .patterns
                    .converted(pattern)
                    .is_some_and(|regex| regex.is_match(text)),
                (Some(_), _) => true,
                (None, _) => false,
            },
            // Beside an `additionalProperties` that is `false` or a schema, that keyword
            // checks the properties and the pattern properties with its own
            "patternProperties" => {
                stands_for_its_properties(parent)
                    || self.pattern_properties(value, base, instance, mode)
            }
            "properties" => {
                stands_for_its_properties(parent) || self.properties(value, base, instance, mode)
            }
            "prefixItems" => match (value, instance) {
                (JsonValue::Array(schemas), JsonValue::Array(items)) => schemas
                    .iter()
                    .zip(items)
                    .enumerate()
                    .all(|(index, (schema, item))| {
                        self.member(schema, base, || Step::Index(index), item, mode)
                    }),
                (JsonValue::Array(_), _) => true,
                _ => false,
            },
            // A schema for each name; `false` for no property at all; anything else nothing
            "propertyNames" => match (value, instance) {
                (JsonValue::Object(_), JsonValue::Object(properties)) => {
                    self.made_for_the_check += 1;
                    let valid = properties.keys().all(|name| {
                        let name = JsonValue::String(name.clone());
                        self.node(value, base, &name, mode)
                    });
                    self.made_for_the_check -= 1;
                    valid
                }
                (JsonValue::Bool(false), JsonValue::Object(properties)) => properties.is_empty(),
                _ => true,
            },
            "required" => required(value, instance),
            "type" => match value {
                JsonValue::String(name) => is_of_type(name, instance),
                JsonValue::Array(names) => names
                    .iter()
                    .any(|name| name.as_str().is_some_and(|name| is_of_type(name, instance))),
                _ => false,
            },
            "unevaluatedProperties" => {
                value == &JsonValue::Bool(true)
                    || self.unevaluated_properties(parent, value, base, instance, mode)
            }
            "uniqueItems" => match (value, instance) {
                (JsonValue::Bool(true), JsonValue::Array(items)) => {
                    unique_as_the_meta_schema_check_compared(items)
                }
                _ => true,
            },
            _ => true,
        }
    }

    /// `$ref`: the value against the schema the reference resolves to, compiled when a value
    /// first reaches it. A reference that resolves to nothing, or to a schema that does not
    /// compile, admits no value.
    fn reference(
        &mut self,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let Some((url, scope, target)) = self.resolved(value, base) else {
            return false;
        };
        let known = self
            .references
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url.as_str())
            .copied();
        let compiles = match known {
            Some(compiles) => compiles,
            None => {
                let compiles = Compile::new(self.view, self.patterns)
                    .schema(target, &scope)
                    .is_ok();
                self.references
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(url.into(), compiles);
                compiles
            }
        };
        if !compiles {
            return false;
        }
        let scope = self.base(scope);
        self.node(target, scope, instance, mode)
    }

    /// The URL of the reference `value`, made under `base`, and the schema it resolves to,
    /// with the base URI that schema is compiled under.
    fn resolved(&self, value: &JsonValue, base: usize) -> Option<(Url, Url, &'a JsonValue)> {
        let reference = value.as_str()?;
        let url = self.bases.get(base)?.join(reference).ok()?;
        let (scope, target) = self.view.resolve(&url, reference).ok()?;
        Some((url, compilation_base(scope).ok()?, target))
    }

    /// `additionalProperties` other than `true`, with the `properties` and the
    /// `patternProperties` beside it: each property against the schema of its name and the
    /// schemas of the patterns its name matches, and, with neither, against `value`.
    fn additional_properties(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let Some(object) = instance.as_object() else {
            return true;
        };
        let properties = parent.get("properties").and_then(JsonValue::as_object);
        let patterns = parent
            .get("patternProperties")
            .and_then(JsonValue::as_object);
        for (name, member) in object {
            let mut evaluated = false;
            if let Some(schema) = properties.and_then(|properties| properties.get(name)) {
                evaluated = true;
                if !self.member(schema, base, || Step::Name(name.clone()), member, mode) {
                    return false;
                }
            }
            for (pattern, schema) in patterns.into_iter().flatten() {
                if self.names(pattern, name) {
                    evaluated = true;
                    if !self.member(schema, base, || Step::Name(name.clone()), member, mode) {
                        return false;
                    }
                }
            }
            if !evaluated && !self.member(value, base, || Step::Name(name.clone()), member, mode) {
                return false;
            }
        }
        true
    }

    /// Whether the name `pattern` of a `patternProperties` matches the property name `name`.
    fn names(&self, pattern: &str, name: &str) -> bool {
        self.patterns
            .as_written(pattern)
            .is_some_and(|regex| regex.is_match(name))
    }

    fn properties(
        &mut self,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let (Some(schemas), Some(object)) = (value.as_object(), instance.as_object()) else {
            return value.is_object();
        };
        schemas.iter().all(|(name, schema)| {
            object.get(name).is_none_or(|member| {
                self.member(schema, base, || Step::Name(name.clone()), member, mode)
            })
        })
    }

    fn pattern_properties(
        &mut self,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let (Some(schemas), Some(object)) = (value.as_object(), instance.as_object()) else {
            return value.is_object();
        };
        schemas.iter().all(|(pattern, schema)| {
            object.iter().all(|(name, member)| {
                !self.names(pattern, name)
                    || self.member(schema, base, || Step::Name(name.clone()), member, mode)
            })
        })
    }

    /// `contains`, with the `minContains` and `maxContains` beside it: how many items follow
    /// `value`. With neither, or `maxContains` alone, at least one must; `minContains` alone
    /// sets the least; both set the least and the most.
    fn contains(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
    ) -> bool {
        let Some(items) = instance.as_array() else {
            return true;
        };
        let least = parent.get("minContains").and_then(JsonValue::as_u64);
        let most = parent.get("maxContains").and_then(JsonValue::as_u64);
        let enough = match (least, most) {
            (Some(least), _) => least,
            (None, _) => 1,
        };
        let mut matches = 0_u64;
        for item in items {
            if self.node(value, base, item, Mode::Deciding) {
                matches += 1;
                match most {
                    Some(most) if matches > most => return false,
                    Some(_) => {}
                    // Without a most, enough is all that is counted
                    None if matches >= enough => return true,
                    None => {}
                }
            }
        }
        matches >= enough
    }

    /// `dependencies`, `dependentRequired` and `dependentSchemas`: for each property named
    /// that the value has, the properties a list requires (`lists`) or the schema the value
    /// must follow (`schemas`).
    fn dependent(
        &mut self,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
        lists: bool,
        schemas: bool,
    ) -> bool {
        let Some(dependencies) = value.as_object() else {
            return false;
        };
        let Some(object) = instance.as_object() else {
            return true;
        };
        dependencies.iter().all(|(name, dependency)| {
            if !object.contains_key(name) {
                return true;
            }
            match dependency {
                JsonValue::Array(_) if lists => required(dependency, instance),
                _ if schemas => self.node(dependency, base, instance, mode),
                _ => false,
            }
        })
    }

    /// `unevaluatedProperties` other than `true`: every property must be evaluated by a
    /// keyword of `parent`, or by `value`, and follow what evaluates it.
    fn unevaluated_properties(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> bool {
        let Some(object) = instance.as_object() else {
            return true;
        };
        self.not_final += 1;
        let valid = object.iter().all(|(name, member)| {
            self.evaluated(parent, value, base, instance, name, member, mode) == Some(true)
        });
        self.not_final -= 1;
        valid
    }

    /// Whether the property `name` of `instance`, holding `member`, follows what evaluates it
    /// in the object `parent`, whose unevaluated properties follow `unevaluated`; `None` when
    /// nothing evaluates it. What evaluates a property is the first of: its schema in
    /// `properties`; the `patternProperties` its name matches; the `if`, then the `then` or
    /// the `else` the value takes; a `dependentSchemas` of a property the value has; the
    /// schema a `$ref` resolves to; the `allOf`, then the `anyOf`, then the `oneOf`
    /// ([`Self::evaluated_among`]); `additionalProperties`; `unevaluated`. Each schema object
    /// among those is read the same way for what it evaluates, with its own
    /// `unevaluatedProperties` or else `unevaluated`, and under the base URI of `parent`.
    #[allow(clippy::too_many_arguments)]
    fn evaluated(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        name: &str,
        member: &JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        if self.too_deep {
            return Some(false);
        }
        if self.depth >= MAX_DEPTH {
            self.too_deep = true;
            return Some(false);
        }
        self.depth += 1;
        let evaluated =
            self.evaluated_within(parent, unevaluated, base, instance, name, member, mode);
        self.depth -= 1;
        evaluated
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluated_within(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        name: &str,
        member: &JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        if let Some(schema) = parent
            .get("properties")
            .and_then(JsonValue::as_object)
            .and_then(|properties| properties.get(name))
        {
            return Some(self.node(schema, base, member, mode));
        }
        if let Some(patterns) = parent
            .get("patternProperties")
            .and_then(JsonValue::as_object)
        {
            let mut matched = false;
            let mut valid = true;
            for (pattern, schema) in patterns {
                if self.names(pattern, name) {
                    matched = true;
                    valid = self.node(schema, base, member, mode) && valid;
                }
            }
            if matched {
                return Some(valid);
            }
        }
        if let Some(condition) = parent.get("if") {
            let mut evaluated = match condition.as_object() {
                Some(schema) => self.evaluated(
                    schema,
                    of_unevaluated(schema, unevaluated),
                    base,
                    instance,
                    name,
                    member,
                    mode,
                ),
                None => None,
            };
            if evaluated.is_none() {
                let branch = if self.node(condition, base, instance, mode) {
                    parent.get("then")
                } else {
                    parent.get("else")
                };
                if let Some(schema) = branch.and_then(JsonValue::as_object) {
                    evaluated = self.evaluated(
                        schema,
                        of_unevaluated(schema, unevaluated),
                        base,
                        instance,
                        name,
                        member,
                        mode,
                    );
                }
            }
            if evaluated.is_some() {
                return evaluated;
            }
        }
        if let Some(dependent) = parent
            .get("dependentSchemas")
            .and_then(JsonValue::as_object)
        {
            let object = instance.as_object();
            for (dependency, schema) in dependent {
                if !object.is_some_and(|object| object.contains_key(dependency)) {
                    continue;
                }
                if let Some(schema) = schema.as_object() {
                    let evaluated = self.evaluated(
                        schema,
                        of_unevaluated(schema, unevaluated),
                        base,
                        instance,
                        name,
                        member,
                        mode,
                    );
                    if evaluated.is_some() {
                        return evaluated;
                    }
                }
            }
        }
        if let Some(reference) = parent.get("$ref") {
            if let Some((_, scope, target)) = self.resolved(reference, base) {
                if let Some(schema) = target.as_object() {
                    let scope = self.base(scope);
                    let evaluated = self.evaluated(
                        schema,
                        of_unevaluated(schema, unevaluated),
                        scope,
                        instance,
                        name,
                        member,
                        mode,
                    );
                    if evaluated.is_some() {
                        return evaluated;
                    }
                }
            }
        }
        for combinator in [Combinator::All, Combinator::Any, Combinator::One] {
            if let Some(JsonValue::Array(schemas)) = parent.get(combinator.keyword()) {
                let evaluated = self.evaluated_among(
                    combinator,
                    schemas,
                    unevaluated,
                    base,
                    instance,
                    name,
                    member,
                    mode,
                );
                if evaluated.is_some() {
                    return evaluated;
                }
            }
        }
        match parent.get("additionalProperties") {
            Some(JsonValue::Bool(true)) => return Some(true),
            Some(JsonValue::Bool(false)) | None => {}
            Some(schema) => return Some(self.node(schema, base, member, mode)),
        }
        match unevaluated {
            JsonValue::Bool(true) => Some(true),
            JsonValue::Bool(false) => None,
            schema => Some(self.node(schema, base, member, mode)),
        }
    }

    /// What the schema objects of an `allOf`, `anyOf` or `oneOf` make of a property, each
    /// read for what it evaluates and for whether the whole value follows it:
    /// - `allOf`, when the value follows every one: where the value is decided, whether one
    ///   of them evaluates the property and it follows that; where it is reported on, whether
    ///   it follows all that evaluate it, or nothing when none does. Nothing when the value
    ///   breaks one.
    /// - `anyOf`: evaluated and followed when the value follows one that evaluates the
    ///   property and the property follows it.
    /// - `oneOf`: what the one the value follows makes of the property; nothing once the value
    ///   follows a second after one that evaluates it.
    #[allow(clippy::too_many_arguments)]
    fn evaluated_among(
        &mut self,
        combinator: Combinator,
        schemas: &'a [JsonValue],
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        name: &str,
        member: &JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        let mut made = schemas
            .iter()
            .filter_map(|schema| Some((schema, schema.as_object()?)))
            .collect::<Vec<_>>()
            .into_iter();
        let of =
            |run: &mut Self, (schema, object): (&'a JsonValue, &'a JsonMap<String, JsonValue>)| {
                let property = run.evaluated(
                    object,
                    of_unevaluated(object, unevaluated),
                    base,
                    instance,
                    name,
                    member,
                    mode,
                );
                (property, run.node(schema, base, instance, mode))
            };
        match combinator {
            Combinator::All => {
                let results: Vec<(Option<bool>, bool)> =
                    made.map(|schema| of(self, schema)).collect();
                if !results.iter().all(|(_, follows)| *follows) {
                    return None;
                }
                match mode {
                    Mode::Deciding => {
                        Some(results.iter().any(|(property, _)| *property == Some(true)))
                    }
                    Mode::Reporting => results
                        .iter()
                        .filter_map(|(property, _)| *property)
                        .reduce(|all, property| all && property),
                }
            }
            Combinator::One => {
                let mut evaluated = None;
                for schema in made.by_ref() {
                    let (property, follows) = of(self, schema);
                    if follows {
                        if evaluated.is_some() {
                            return None;
                        }
                        evaluated = property;
                    }
                }
                evaluated
            }
            Combinator::Any => made
                .any(|schema| of(self, schema) == (Some(true), true))
                .then_some(true),
        }
    }
}

#[derive(Clone, Copy)]
enum Combinator {
    All,
    Any,
    One,
}

impl Combinator {
    fn keyword(self) -> &'static str {
        match self {
            Combinator::All => "allOf",
            Combinator::Any => "anyOf",
            Combinator::One => "oneOf",
        }
    }
}

impl<'v, 'a> Run<'v, 'a> {
    /// What `instance` breaks of the keyword `keyword` of `parent`, which it does not follow,
    /// worded for a client.
    fn broken(
        &mut self,
        parent: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
    ) -> Violation {
        let generic = || {
            Violation::new(
                keyword,
                format!("{} does not follow \"{keyword}\": {value}", shown(instance)),
            )
        };
        let violation = match keyword {
            "required" => first_missing(value, instance)
                .map(Violation::missing)
                .unwrap_or_else(generic),
            "dependentRequired" | "dependencies" => value
                .as_object()
                .zip(instance.as_object())
                .and_then(|(dependencies, object)| {
                    dependencies
                        .iter()
                        .filter(|(name, _)| object.contains_key(name.as_str()))
                        .find_map(|(_, names)| first_missing(names, instance))
                })
                .map(Violation::missing)
                .unwrap_or_else(generic),
            "additionalProperties" if value == &JsonValue::Bool(false) => {
                let properties = parent.get("properties").and_then(JsonValue::as_object);
                let patterns = parent
                    .get("patternProperties")
                    .and_then(JsonValue::as_object);
                let unexpected: Vec<JsonValue> = instance
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, _)| name)
                    .filter(|name| {
                        !properties.is_some_and(|properties| properties.contains_key(*name))
                            && !patterns
                                .into_iter()
                                .flatten()
                                .any(|(pattern, _)| self.names(pattern, name))
                    })
                    .map(|name| JsonValue::from(name.as_str()))
                    .collect();
                let listed = unexpected
                    .iter()
                    .filter_map(JsonValue::as_str)
                    .map(|name| format!("'{name}'"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut violation = Violation::new(
                    keyword,
                    format!(
                        "Additional properties are not allowed ({listed} {} unexpected)",
                        if unexpected.len() == 1 { "was" } else { "were" }
                    ),
                );
                violation.params.insert(
                    "additionalProperties".to_string(),
                    JsonValue::Array(unexpected),
                );
                violation
            }
            "enum" => {
                let mut violation = Violation::new(
                    keyword,
                    format!("{} is not one of the values allowed", shown(instance)),
                );
                violation.params.insert("enum".to_string(), value.clone());
                violation
            }
            "byteArray" => match instance.as_array() {
                None => Violation::new(
                    "type",
                    format!("{} is not of type \"array\"", shown(instance)),
                ),
                Some(items) => {
                    let broken = items
                        .iter()
                        .enumerate()
                        .find(|(_, item)| !item.as_u64().is_some_and(|byte| byte <= 255));
                    match broken {
                        Some((index, item)) => {
                            self.path.push(Step::Index(index));
                            let violation = if item.is_u64() {
                                Violation::new(
                                    "maximum",
                                    format!("{item} is greater than the maximum of 255"),
                                )
                            } else {
                                Violation::new(
                                    "type",
                                    format!("{} is not of type \"integer\"", shown(item)),
                                )
                            }
                            .at(&self.path);
                            self.path.pop();
                            return violation;
                        }
                        None => generic(),
                    }
                }
            },
            // The schema a reference names, where it is that schema that does not compile
            "$ref" => match self.resolved(value, base) {
                Some((_, scope, target)) => {
                    match Compile::new(self.view, self.patterns).schema(target, &scope) {
                        Err(refusal) => Violation::new(refusal.keyword, refusal.message),
                        Ok(()) => generic(),
                    }
                }
                None => Violation::new(keyword, format!("{value} names no schema")),
            },
            "type" => Violation::new(
                keyword,
                format!("{} is not of type {value}", shown(instance)),
            ),
            "const" => Violation::new(keyword, format!("{value} was expected")),
            "pattern" => Violation::new(
                keyword,
                format!("{} does not match {value}", shown(instance)),
            ),
            "format" => Violation::new(keyword, format!("{} is not a {value}", shown(instance))),
            "uniqueItems" => Violation::new(
                keyword,
                format!("{} has non-unique elements", shown(instance)),
            ),
            _ => generic(),
        };
        violation.at(&self.path)
    }
}

/// The first name of the list `names` that `instance`, an object, has no property of.
fn first_missing<'n>(names: &'n JsonValue, instance: &JsonValue) -> Option<&'n str> {
    let object = instance.as_object()?;
    names
        .as_array()?
        .iter()
        .filter_map(JsonValue::as_str)
        .find(|name| !object.contains_key(*name))
}

/// `instance` as an error shows it: as JSON, cut short where it is long.
fn shown(instance: &JsonValue) -> String {
    const SHOWN: usize = 200;
    let text = instance.to_string();
    if text.len() <= SHOWN {
        return text;
    }
    let mut end = SHOWN;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// The JSON pointer of the place `steps` lead to.
fn pointer(steps: &[Step]) -> String {
    let mut pointer = String::new();
    for step in steps {
        pointer.push('/');
        match step {
            Step::Name(name) => pointer.push_str(&name.replace('~', "~0").replace('/', "~1")),
            Step::Index(index) => pointer.push_str(&index.to_string()),
        }
    }
    pointer
}

/// `byteArray` where the value is reported on: a list of unsigned integers up to 255.
fn is_byte_array(instance: &JsonValue) -> bool {
    instance.as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| item.as_u64().is_some_and(|byte| byte <= u64::from(u8::MAX)))
    })
}

/// `const`: a number within `f64::EPSILON` of a number, as floats; any other value equal to
/// its like ([`equal_json`]).
fn const_admits(constant: &JsonValue, instance: &JsonValue) -> bool {
    match (constant, instance) {
        (JsonValue::Number(constant), JsonValue::Number(item)) => {
            match (constant.as_f64(), item.as_f64()) {
                (Some(constant), Some(item)) => (constant - item).abs() < f64::EPSILON,
                _ => false,
            }
        }
        (JsonValue::Number(_), _) => false,
        _ => equal_json(constant, instance),
    }
}

/// A numeric bound: a number is held to `limit` by `holds`; any other value passes.
fn bound(limit: &JsonValue, instance: &JsonValue, holds: impl Fn(Num, Num) -> bool) -> bool {
    match (limit, instance) {
        (JsonValue::Number(limit), JsonValue::Number(item)) => {
            holds(Num::of_json(item), Num::of_json(limit))
        }
        (JsonValue::Number(_), _) => true,
        _ => false,
    }
}

/// A count keyword: the size of a value that has one is held to the unsigned `limit` by
/// `holds`; a value without one passes.
fn count(limit: &JsonValue, size: Option<usize>, holds: impl Fn(u64, u64) -> bool) -> bool {
    match (limit.as_u64(), size) {
        (Some(limit), Some(size)) => holds(size as u64, limit),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The number of characters of a string.
fn characters(instance: &JsonValue) -> Option<usize> {
    instance.as_str().map(|text| text.chars().count())
}

/// `required`, or a list of a `dependencies` or a `dependentRequired`: an object has each
/// property named; any other value passes.
fn required(names: &JsonValue, instance: &JsonValue) -> bool {
    let Some(names) = names.as_array() else {
        return false;
    };
    let Some(object) = instance.as_object() else {
        return true;
    };
    names
        .iter()
        .all(|name| name.as_str().is_some_and(|name| object.contains_key(name)))
}

/// Whether `instance` is of the JSON type `name`: a number is an integer when it reads as
/// one or as a float with no fractional part.
fn is_of_type(name: &str, instance: &JsonValue) -> bool {
    match (name, instance) {
        ("array", JsonValue::Array(_))
        | ("boolean", JsonValue::Bool(_))
        | ("null", JsonValue::Null)
        | ("number", JsonValue::Number(_))
        | ("object", JsonValue::Object(_))
        | ("string", JsonValue::String(_)) => true,
        ("integer", JsonValue::Number(number)) => {
            number.is_u64()
                || number.is_i64()
                || number.as_f64().is_some_and(|number| number.fract() == 0.)
        }
        _ => false,
    }
}

/// Whether `text` follows the format `format`, one of [`KNOWN_FORMATS`]. A `regex` is a
/// pattern that compiles under `size_limit`, as the validator compiled one.
fn format_admits_named(format: &str, text: &str, size_limit: Option<usize>) -> bool {
    let format = match format {
        "date" => ValidatorFormat::Date,
        "date-time" => ValidatorFormat::DateTime,
        "email" => ValidatorFormat::Email,
        "hostname" => ValidatorFormat::Hostname,
        "idn-email" => ValidatorFormat::IdnEmail,
        "ipv4" => ValidatorFormat::Ipv4,
        "ipv6" => ValidatorFormat::Ipv6,
        "regex" => return validator_regex_within(text, size_limit).is_some(),
        "time" => ValidatorFormat::Time,
        "uri" => ValidatorFormat::Uri,
        _ => {
            debug_assert!(!KNOWN_FORMATS.contains(&format));
            return false;
        }
    };
    format_admits(format, text)
}
