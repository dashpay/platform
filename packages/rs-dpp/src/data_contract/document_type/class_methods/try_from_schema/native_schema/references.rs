//! `refersTo` declarations, on properties, on array elements and as `ownerRefersTo` or
//! `creatorRefersTo`, with the grammars of their `findBy`, `where` and `constraints`.

use super::*;

/// The prefix a `refersTo` reads a value from the referring document with: a `contractId`
/// and a `documentType` written `"$self.<property>"` name the target through the document
/// (protocol version 15).
pub(in super::super) const REFERRING_DOCUMENT_PREFIX: &str = "$self.";

/// Whether `value` is written with the prefix that reads from the referring document.
fn is_read_from_referring_document(value: &JsonValue) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.starts_with(REFERRING_DOCUMENT_PREFIX))
}

/// Whether a `refersTo` declaration names its target through the referring document: its
/// `contractId` or its `documentType` is read from it, or it carries
/// `documentTypeRequirements`.
fn names_its_target(map: &JsonMap<String, JsonValue>) -> bool {
    map.contains_key("documentTypeRequirements")
        || ["contractId", "documentType"]
            .iter()
            .any(|key| map.get(*key).is_some_and(is_read_from_referring_document))
}

/// The kinds of document a `refersTo` naming its target through the referring document
/// points at.
const DYNAMIC_TARGET_KINDS: [&str; 2] = ["permanentDocument", "moderatedDocument"];

/// The operands a slot's `when` reads as a string, and the two lists it looks into.
const SLOT_CONDITION_STRINGS: [&str; 2] = ["$kind", "$property"];
const SLOT_CONDITION_LISTS: [&str; 3] = [
    "$moderatorAbilities.deleteKeepsFields",
    "$moderatorAbilities.changeFields",
    "$electedAbilities",
];

/// The settings of the referenced type a `present` or an `absent` tests.
const SLOT_CONDITION_SETTINGS: [&str; 3] = [
    "$moderatorAbilities.deleteWithin",
    "$moderatorAbilities.deleteSettled",
    "$moderatorAbilities.deleteSettled.approversPredateDocument",
];

/// The keys of a condition of a slot's `when`, each the one key of its object.
const SLOT_CONDITION_KEYS: [&str; 12] = [
    "equal",
    "notEqual",
    "in",
    "notIn",
    "contains",
    "present",
    "absent",
    "not",
    "anyOf",
    "allOf",
    "ifThen",
    "ifThenElse",
];

/// The keys of a `refersTo` declaration under protocol version 15's rules: meta-schema v3's,
/// and the one protocol version 15 adds.
const REFERS_TO_KEYS: [&str; 15] =
    concatenated(META_SCHEMA_V3_REFERS_TO_KEYS, ["documentTypeRequirements"]);

/// The keys meta-schema v3 admits in a `refersTo` declaration.
const META_SCHEMA_V3_REFERS_TO_KEYS: [&str; 14] = [
    "type",
    "anyOf",
    "allOf",
    "contractId",
    "documentType",
    "contractRequirements",
    "keyIdProperty",
    "identityProperty",
    "keyRequirements",
    "findBy",
    "where",
    "inList",
    "consume",
    "constraints",
];

impl Checker<'_> {
    /// A `refersTo` declaration: its keys, their placement and the grammar of each.
    pub(super) fn refers_to(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        if self.admits_protocol_15_grammar() {
            self.closed(map, &REFERS_TO_KEYS)?;
        } else {
            self.closed(map, &META_SCHEMA_V3_REFERS_TO_KEYS)?;
        }
        let has = |key: &str| map.contains_key(key);
        if has("anyOf") || has("allOf") {
            self.property_count(map, None, Some(1))?;
        } else {
            self.required(map, &["type"])?;
        }
        let reads_its_target = names_its_target(map);
        for (key, keyword) in map {
            self.at(key, |c| {
                // Both kinds, which only a reference naming its target through the
                // referring document lists (protocol version 15)
                if key == "type"
                    && reads_its_target
                    && keyword.is_array()
                    && c.admits_protocol_15_grammar()
                {
                    return c.reference_kind_list(keyword);
                }
                c.refers_to_keyword(key, keyword)
            })?;
        }
        let target = map.get("type").and_then(JsonValue::as_str);
        if has("constraints") || has("consume") {
            self.required(map, &["findBy"])?;
            if has("inList") {
                return Err(self.not_error(
                    json!({ "required": ["inList"] }),
                    "a refersTo with constraints or consume takes no inList",
                ));
            }
        }
        let chooses_first = map
            .get("constraints")
            .and_then(JsonValue::as_object)
            .is_some_and(|constraints| constraints.contains_key("chooseFirst"));
        if has("consume") || chooses_first {
            self.required(map, &["type"])?;
            self.member_constant(map, "type", json!("deletableDocument"))?;
        }
        // A reference naming its target through the referring document: a permanent or
        // moderated document found by its id, with nothing beside it that needs the
        // referenced type at registration
        if names_its_target(map) {
            self.required(map, &["type", "contractId", "documentType"])?;
            self.member(map, "type", |c, target| {
                if target.is_array() {
                    return Ok(());
                }
                c.one_of_strings(target, &DYNAMIC_TARGET_KINDS)
            })?;
            // Both are read from the referring document, or neither
            for key in ["contractId", "documentType"] {
                self.member(map, key, |c, value| c.read_from_referring_document(value))?;
            }
            for name in ["findBy", "where", "inList", "consume", "constraints"] {
                self.absent(map, name)?;
            }
        } else if matches!(
            target,
            Some("permanentDocument" | "deletableDocument" | "moderatedDocument")
        ) {
            self.required(map, &["type", "documentType"])?;
        } else {
            for name in ["contractId", "documentType", "findBy", "where"] {
                self.absent(map, name)?;
            }
        }
        if target == Some("moderatedDocument") {
            self.absent(map, "findBy")?;
        }
        if has("inList") {
            self.required(map, &["type", "findBy"])?;
            self.member_constant(map, "type", json!("permanentDocument"))?;
            self.member(map, "findBy", |c, find_by| {
                if let Some(find_by) = find_by.as_object() {
                    c.required(find_by, &["$id"])?;
                    c.property_count(find_by, None, Some(1))?;
                }
                Ok(())
            })?;
        }
        let finds_by_id = map
            .get("findBy")
            .and_then(JsonValue::as_object)
            .is_some_and(|find_by| find_by.contains_key("$id"));
        if finds_by_id {
            self.required(map, &["inList"])?;
        }
        if target == Some("identityPublicKey") {
            match (has("keyIdProperty"), has("identityProperty")) {
                (true, false) | (false, true) => {}
                _ => {
                    return Err(self.fail(
                        "oneOfNotValid",
                        "an identityPublicKey refersTo takes exactly one of keyIdProperty and identityProperty",
                    ))
                }
            }
        } else {
            for name in ["keyIdProperty", "identityProperty", "keyRequirements"] {
                self.absent(map, name)?;
            }
        }
        if target != Some("contract") {
            self.absent(map, "contractRequirements")?;
        }
        Ok(())
    }

    /// A `type` listing both kinds a reference naming its target through the referring
    /// document points at.
    fn reference_kind_list(&self, value: &JsonValue) -> Checked {
        let kinds = self.array(value)?;
        for (index, kind) in kinds.iter().enumerate() {
            self.at(index, |c| c.one_of_strings(kind, &DYNAMIC_TARGET_KINDS))?;
        }
        self.item_count(
            kinds,
            Some(DYNAMIC_TARGET_KINDS.len()),
            Some(DYNAMIC_TARGET_KINDS.len()),
        )?;
        self.unique(kinds)
    }

    /// Refuses a declaration naming its target through the referring document where a
    /// reference names it in the schema: an operand of an expression, `ownerRefersTo` and
    /// `creatorRefersTo`.
    fn names_its_target_in_the_schema(&self, map: &JsonMap<String, JsonValue>) -> Checked {
        self.absent(map, "documentTypeRequirements")?;
        if names_its_target(map) {
            return Err(self.fail(
                "not",
                "a refersTo here names its contract and document type in the schema, not \
                 through the referring document",
            ));
        }
        Ok(())
    }

    /// `"$self.<property>"`: a top-level property of the referring document, a name of 1 to
    /// 64 letters, digits or underscores after the prefix.
    fn read_from_referring_document(&self, value: &JsonValue) -> Checked {
        let property = self
            .string(value)?
            .strip_prefix(REFERRING_DOCUMENT_PREFIX)
            .map(|property| json!(property))
            .ok_or_else(|| self.no_branch(value))?;
        self.string_of_length(&property, 1, Some(64))?;
        self.word(&property)
    }

    fn refers_to_keyword(&self, key: &str, value: &JsonValue) -> Checked {
        match key {
            "type" => self.one_of_strings(
                value,
                &[
                    "identity",
                    "contract",
                    "token",
                    "permanentDocument",
                    "identityPublicKey",
                    "deletableDocument",
                    "moderatedDocument",
                ],
            ),
            "anyOf" | "allOf" => self.reference_operands(key, value),
            "contractId" => {
                if is_read_from_referring_document(value) && self.admits_protocol_15_grammar() {
                    return self.read_from_referring_document(value);
                }
                if let Some(text) = value.as_str() {
                    let length = text.chars().count();
                    let base58 = text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'));
                    if (32..=44).contains(&length) && base58 {
                        return Ok(());
                    }
                } else if let Some(items) = value.as_array() {
                    let bytes = items.len() == 32
                        && items.iter().all(|item| {
                            item.as_number().is_some_and(|number| {
                                is_integer(number)
                                    && !number_below(number, 0)
                                    && !number_above(number, 255)
                            })
                        });
                    if bytes {
                        return Ok(());
                    }
                }
                Err(self.fail("oneOfNotValid", format!("{value} is not a contract id")))
            }
            "documentType" => {
                if is_read_from_referring_document(value) && self.admits_protocol_15_grammar() {
                    return self.read_from_referring_document(value);
                }
                self.string_of_length(value, 1, Some(64))?;
                self.word(value)
            }
            "documentTypeRequirements" => self.document_type_requirements(value),
            "contractRequirements" => {
                let map = self.object(value)?;
                self.closed(
                    map,
                    &[
                        "moderation",
                        "minimumAgeSeconds",
                        "minimumSecondsSinceUpdate",
                        "owner",
                        "readonly",
                        "keepsHistory",
                        "ownerProtected",
                    ],
                )?;
                self.property_count(map, Some(1), None)?;
                for (name, requirement) in map {
                    self.at(name, |c| match name.as_str() {
                        "moderation" => c.one_of_strings(requirement, &["elected", "electionOpen"]),
                        "minimumAgeSeconds" | "minimumSecondsSinceUpdate" => {
                            c.integer(requirement, Some(1), Some(i64::from(u32::MAX)))
                        }
                        "owner" => c.one_of_strings(requirement, &["self", "other"]),
                        "readonly" | "keepsHistory" => c.constant(requirement, &json!(true)),
                        "ownerProtected" => c.boolean(requirement),
                        _ => Ok(()),
                    })?;
                }
                Ok(())
            }
            "keyIdProperty" | "inList" => self.path(value),
            "identityProperty" => {
                if matches!(value.as_str(), Some("$ownerId" | "$creatorId")) {
                    Ok(())
                } else {
                    self.within("anyOf", value, |c| c.path(value))
                }
            }
            "keyRequirements" => {
                let map = self.object(value)?;
                self.closed(map, &["purpose", "boundTo"])?;
                self.property_count(map, Some(1), None)?;
                self.member(map, "purpose", |c, purpose| {
                    c.one_of_strings(
                        purpose,
                        &[
                            "authentication",
                            "encryption",
                            "decryption",
                            "transfer",
                            "voting",
                            "owner",
                        ],
                    )
                })?;
                self.member(map, "boundTo", |c, bound_to| {
                    c.string_of_length(bound_to, 1, Some(64))?;
                    c.word(bound_to)
                })
            }
            "findBy" => {
                let map = self.object(value)?;
                self.property_count(map, Some(1), Some(10))?;
                for (name, source) in map {
                    self.name_of_length(name, 1, 256)?;
                    self.at(name, |c| c.find_by_source(source))?;
                }
                Ok(())
            }
            "where" => {
                let map = self.object(value)?;
                self.property_count(map, Some(1), Some(10))?;
                for (name, condition) in map {
                    if name.chars().count() > 256 {
                        return Err(self.name_error(
                            name,
                            "maxLength",
                            json!({ "maxLength": 256 }),
                            format!("\"{name}\" is longer than 256 characters"),
                        ));
                    }
                    if !(is_path(name)
                        || matches!(name.as_str(), "$ownerId" | "$creatorId" | "$id"))
                    {
                        return Err(self.name_error(
                            name,
                            "anyOf",
                            json!({}),
                            format!("\"{name}\" is not valid under any of the given schemas"),
                        ));
                    }
                    self.at(name, |c| c.where_condition(condition))?;
                }
                Ok(())
            }
            "consume" => self.constant(value, &json!(true)),
            "constraints" => self.reference_constraints(value),
            _ => Ok(()),
        }
    }

    /// `documentTypeRequirements`: named slots, each describing a property the referenced
    /// document type must have, and `require`, which of them must be filled. That the names
    /// it uses are slots is the parser's to check.
    fn document_type_requirements(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &["properties", "require", "when"])?;
        self.required(map, &["properties"])?;
        self.member(map, "properties", |c, properties| {
            let slots = c.object(properties)?;
            c.property_count(slots, Some(1), None)?;
            for (name, slot) in slots {
                c.at(name, |c| {
                    c.name_of_length(name, 1, 64)?;
                    c.requirement_slot(slot)
                })?;
            }
            Ok(())
        })?;
        self.member(map, "require", |c, require| {
            if require.is_string() {
                return c.word(require);
            }
            c.slot_combinator(require, true)
        })?;
        // A condition on the type as a whole: that it reads no property is the parser's
        // to check
        self.member(map, "when", |c, when| c.slot_condition(when))
    }

    /// One slot of `documentTypeRequirements.properties`.
    fn requirement_slot(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(
            map,
            &[
                "name",
                "type",
                "byteArray",
                "maxBytes",
                "distinctFrom",
                "when",
            ],
        )?;
        self.required(map, &["name", "type"])?;
        // `$any`, a property name, or `$self.<property>` for the name the referring
        // document gives: which of the three a string is, the parser tells
        self.member(map, "name", |c, name| {
            if is_read_from_referring_document(name) {
                return c.read_from_referring_document(name);
            }
            c.string_of_length(name, 1, Some(64)).map(drop)
        })?;
        self.member(map, "type", |c, value_type| {
            c.one_of_strings(
                value_type,
                &["string", "identifier", "integer", "boolean", "array"],
            )
        })?;
        self.member(map, "byteArray", |c, byte_array| {
            c.constant(byte_array, &json!(true))
        })?;
        self.member(map, "maxBytes", |c, max_bytes| {
            c.integer(max_bytes, Some(1), Some(i64::from(u32::MAX)))
        })?;
        self.member(map, "distinctFrom", |c, distinct_from| {
            if distinct_from.is_string() {
                return c.word(distinct_from);
            }
            let others = c.array(distinct_from)?;
            c.item_count(others, Some(1), None)?;
            c.unique(others)?;
            for (index, other) in others.iter().enumerate() {
                c.at(index, |c| c.word(other))?;
            }
            Ok(())
        })?;
        self.member(map, "when", |c, when| c.slot_condition(when))
    }

    /// A slot's `when`, or a condition inside one: the shape of a `propertyConstraints`
    /// condition over what the referenced document type says of a property. What each
    /// comparison may pair, and how many conditions one `when` holds, is the parser's to
    /// check.
    fn slot_condition(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &SLOT_CONDITION_KEYS)?;
        self.property_count(map, Some(1), Some(1))?;
        for (key, operand) in map {
            self.at(key, |c| match key.as_str() {
                "equal" | "notEqual" => c.tuple(operand, 2, 2, |c, _, item| {
                    c.slot_condition_string(item, &SLOT_CONDITION_STRINGS)
                }),
                "in" | "notIn" => c.tuple(operand, 2, 2, |c, index, item| {
                    if index == 0 {
                        return c.one_of_strings(item, &SLOT_CONDITION_STRINGS);
                    }
                    let members = c.array(item)?;
                    for (index, member) in members.iter().enumerate() {
                        c.at(index, |c| {
                            c.string_of_length(
                                member,
                                1,
                                Some(c.max_requirement_condition_text_length),
                            )
                            .map(drop)
                        })?;
                    }
                    c.item_count(members, Some(2), None)?;
                    c.unique(members)
                }),
                "contains" => c.tuple(operand, 2, 2, |c, index, item| {
                    if index == 0 {
                        c.one_of_strings(item, &SLOT_CONDITION_LISTS)
                    } else {
                        c.slot_condition_string(item, &["$property"])
                    }
                }),
                "anyOf" | "allOf" => {
                    let items = c.array(operand)?;
                    for (index, item) in items.iter().enumerate() {
                        c.at(index, |c| {
                            c.slot_condition(item)?;
                            match item.as_object() {
                                Some(item) => c.absent(item, key),
                                None => Ok(()),
                            }
                        })?;
                    }
                    c.item_count(items, Some(2), None)?;
                    c.unique(items)
                }
                "not" => {
                    c.slot_condition(operand)?;
                    match operand.as_object() {
                        Some(negated) => {
                            c.absent(negated, "not")?;
                            c.absent(negated, "notIn")
                        }
                        None => Ok(()),
                    }
                }
                "present" | "absent" => c.one_of_strings(operand, &SLOT_CONDITION_SETTINGS),
                "ifThen" => c.tuple(operand, 2, 2, |c, _, item| c.slot_condition(item)),
                "ifThenElse" => c.tuple(operand, 3, 3, |c, _, item| c.slot_condition(item)),
                _ => Ok(()),
            })?;
        }
        Ok(())
    }

    /// A string a slot's `when` compares: one of `operands`, or `{ "const": <string> }`.
    fn slot_condition_string(&self, value: &JsonValue, operands: &[&str]) -> Checked {
        if value.is_string() {
            return self.one_of_strings(value, operands);
        }
        let constant = self.object(value)?;
        self.closed(constant, &["const"])?;
        self.required(constant, &["const"])?;
        self.member(constant, "const", |c, text| {
            c.string_of_length(text, 1, Some(c.max_requirement_condition_text_length))
                .map(drop)
        })
    }

    /// `anyOf` or `allOf` over slots: the one key of `value`, holding two or more terms. A
    /// term is a slot name or, at the top level alone, the other combinator over slot
    /// names.
    fn slot_combinator(&self, value: &JsonValue, top_level: bool) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &["anyOf", "allOf"])?;
        self.property_count(map, Some(1), Some(1))?;
        for (combinator, terms) in map {
            self.at(combinator, |c| {
                let terms = c.array(terms)?;
                c.item_count(terms, Some(2), None)?;
                for (index, term) in terms.iter().enumerate() {
                    c.at(index, |c| {
                        if term.is_string() {
                            return c.word(term);
                        }
                        if !top_level {
                            return Err(c.no_branch(term));
                        }
                        let inner = c.object(term)?;
                        c.absent(inner, combinator)?;
                        c.slot_combinator(term, false)
                    })?;
                }
                // No term twice. A group repeated with its slots in another order is the
                // parser's to refuse
                c.unique(terms)
            })?;
        }
        Ok(())
    }

    /// The operands of a `refersTo` `anyOf` or `allOf`.
    fn reference_operands(&self, combinator: &str, value: &JsonValue) -> Checked {
        let items = self.array(value)?;
        self.item_count(items, Some(2), None)?;
        self.unique(items)?;
        for (index, operand) in items.iter().enumerate() {
            self.at(index, |c| {
                c.refers_to(operand)?;
                let map = c.object(operand)?;
                c.absent(map, combinator)?;
                c.absent(map, "identityProperty")?;
                c.names_its_target_in_the_schema(map)?;
                c.member(map, "type", |c, target| {
                    c.one_of_strings(
                        target,
                        &["identity", "permanentDocument", "deletableDocument"],
                    )
                })?;
                if map.get("type") == Some(&json!("deletableDocument")) {
                    c.required(map, &["findBy"])?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// `ownerRefersTo` or `creatorRefersTo`: a `refersTo` declaration to an identity or a
    /// document found by `findBy`.
    pub(super) fn owner_refers_to(&self, value: &JsonValue) -> Checked {
        self.refers_to(value)?;
        let map = self.object(value)?;
        self.names_its_target_in_the_schema(map)?;
        self.member(map, "type", |c, target| {
            c.one_of_strings(
                target,
                &["identity", "permanentDocument", "deletableDocument"],
            )
        })?;
        if matches!(
            map.get("type").and_then(JsonValue::as_str),
            Some("permanentDocument" | "deletableDocument")
        ) {
            self.required(map, &["findBy"])?;
        }
        Ok(())
    }

    /// Where a `findBy` entry takes its value from: `.`, `$ownerId`, a property path or a
    /// function.
    fn find_by_source(&self, value: &JsonValue) -> Checked {
        if value.is_object() {
            return self.within("anyOf", value, |c| c.find_by_function(value));
        }
        let admitted = value
            .as_str()
            .is_some_and(|text| text == "." || self.is_writer_name(text))
            || self.short_string_admitted(value, is_path);
        if admitted {
            Ok(())
        } else {
            Err(self.no_branch(value))
        }
    }

    fn find_by_function(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &["function", "params"])?;
        self.required(map, &["function", "params"])?;
        self.member(map, "function", |c, function| {
            c.one_of_strings(function, &["sys.hash.sha256d"])
        })?;
        self.member(map, "params", |c, params| {
            let items = c.array(params)?;
            c.item_count(items, Some(1), Some(16))?;
            for (index, param) in items.iter().enumerate() {
                c.at(index, |c| {
                    let admitted = match param {
                        JsonValue::Object(constant) => {
                            constant.len() == 1
                                && constant
                                    .get("const")
                                    .and_then(JsonValue::as_str)
                                    .is_some_and(|text| (1..=64).contains(&text.chars().count()))
                        }
                        _ => {
                            param
                                .as_str()
                                .is_some_and(|text| text == "." || c.is_writer_name(text))
                                || c.short_string_admitted(param, is_path)
                        }
                    };
                    if admitted {
                        Ok(())
                    } else {
                        Err(c.no_branch(param))
                    }
                })?;
            }
            Ok(())
        })
    }

    /// What a `where` entry compares the referenced value with: a property path,
    /// `$ownerId`, or a condition.
    fn where_condition(&self, value: &JsonValue) -> Checked {
        if value.is_object() {
            return self.within("anyOf", value, |c| c.where_operator(value));
        }
        if value.as_str().is_some_and(|text| self.is_writer_name(text))
            || self.short_string_admitted(value, is_path)
        {
            Ok(())
        } else {
            Err(self.no_branch(value))
        }
    }

    fn where_operator(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.property_count(map, Some(1), Some(1))?;
        self.closed(
            map,
            &[
                "const",
                "notEqual",
                "in",
                "greaterThan",
                "greaterThanOrEqual",
                "lessThan",
                "lessThanOrEqual",
                "contains",
                "containsAll",
            ],
        )?;
        for (key, operand) in map {
            self.at(key, |c| match key.as_str() {
                "const" => c.scalar(operand),
                "notEqual" => {
                    if operand.is_object() {
                        return c.within("anyOf", operand, |c| {
                            c.where_constant(operand, |c, constant| c.scalar(constant))
                        });
                    }
                    if c.short_string_admitted(operand, |text| {
                        c.is_writer_name(text) || is_path(text)
                    }) {
                        Ok(())
                    } else {
                        Err(c.no_branch(operand))
                    }
                }
                "in" => {
                    let items = c.array(operand)?;
                    let of_one_kind = items
                        .iter()
                        .all(|item| item.as_number().is_some_and(is_integer))
                        || items.iter().all(JsonValue::is_boolean)
                        || items.iter().all(JsonValue::is_string);
                    if !of_one_kind {
                        return Err(c.no_branch(operand));
                    }
                    c.item_count(items, Some(2), Some(30))?;
                    c.unique(items)
                }
                "greaterThan" | "greaterThanOrEqual" | "lessThan" | "lessThanOrEqual" => {
                    if operand.is_object() {
                        return c.within("anyOf", operand, |c| {
                            c.where_constant(operand, |c, constant| c.integer(constant, None, None))
                        });
                    }
                    let admitted = c.short_string_admitted(operand, |text| {
                        TIMESTAMP_PROPERTIES.contains(&text) || is_path(text)
                    });
                    if admitted {
                        Ok(())
                    } else {
                        Err(c.no_branch(operand))
                    }
                }
                "contains" => {
                    let text = c.string_of_length(operand, 1, Some(256))?;
                    if c.is_writer_name(text) || is_path(text) {
                        Ok(())
                    } else {
                        Err(c.pattern_error(operand, OWNER_OR_PATH_PATTERN))
                    }
                }
                "containsAll" => c.path(operand),
                _ => Ok(()),
            })?;
        }
        Ok(())
    }

    /// `{ "const": value }`, with `check` on the value.
    fn where_constant(
        &self,
        value: &JsonValue,
        check: impl FnOnce(&Checker<'_>, &JsonValue) -> Checked,
    ) -> Checked {
        let map = self.object(value)?;
        self.closed(map, &["const"])?;
        self.required(map, &["const"])?;
        self.member(map, "const", check)
    }

    /// An integer, a boolean or a string.
    fn scalar(&self, value: &JsonValue) -> Checked {
        let scalar =
            value.as_number().is_some_and(is_integer) || value.is_boolean() || value.is_string();
        if scalar {
            Ok(())
        } else {
            Err(self.type_error(value, &["integer", "boolean", "string"]))
        }
    }

    /// A `refersTo` `constraints`: `minimumAgeBlocks` and `chooseFirst`.
    fn reference_constraints(&self, value: &JsonValue) -> Checked {
        let map = self.object(value)?;
        self.property_count(map, Some(1), None)?;
        self.closed(map, &["minimumAgeBlocks", "chooseFirst"])?;
        self.member(map, "minimumAgeBlocks", |c, blocks| {
            c.integer(blocks, Some(1), Some(i64::from(u32::MAX)))
        })?;
        self.member(map, "chooseFirst", |c, choice| {
            let choice = c.object(choice)?;
            c.closed(choice, &["among", "validWhen", "by"])?;
            c.required(choice, &["among", "validWhen", "by"])?;
            c.member(choice, "among", |c, among| c.path(among))?;
            c.member(choice, "validWhen", |c, valid_when| {
                let map = c.object(valid_when)?;
                c.property_count(map, Some(1), Some(1))?;
                for (name, function) in map {
                    c.name_of_length(name, 1, 256)?;
                    c.name_matching(name, PATH_PATTERN, is_path(name))?;
                    c.at(name, |c| c.find_by_function(function))?;
                }
                Ok(())
            })?;
            c.member(choice, "by", |c, by| {
                let items = c.array(by)?;
                c.item_count(items, Some(1), Some(10))?;
                for (index, order) in items.iter().enumerate() {
                    c.at(index, |c| {
                        let admitted = match order {
                            JsonValue::Object(map) => {
                                map.len() == 1
                                    && map.iter().all(|(name, direction)| {
                                        (1..=256).contains(&name.chars().count())
                                            && matches!(direction.as_str(), Some("asc" | "desc"))
                                    })
                            }
                            _ => order
                                .as_str()
                                .is_some_and(|text| (1..=256).contains(&text.chars().count())),
                        };
                        if admitted {
                            Ok(())
                        } else {
                            Err(c.no_branch(order))
                        }
                    })?;
                }
                Ok(())
            })
        })
    }
}
