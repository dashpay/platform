//! Which additions to `required` a type with permissions takes, judged through the contract
//! update check. The writes that follow an update are run in drive-abci
//! (`document_permissions_tests/contract_update.rs`).

use crate::block::block_info::BlockInfo;
use crate::consensus::codes::ErrorWithCode;
use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use crate::data_contract::validate_update::DataContractUpdateValidationMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::document_permissions::contract_json;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value};

mod stored_documents;

/// The contract at `version` whose one type, `item`, is mutable with the given `properties`,
/// `required` list, `permissions` and further keywords.
fn item_with(
    version: u32,
    properties: Value,
    required: &[&str],
    permissions: &Value,
    keywords: Value,
) -> Value {
    let mut item = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": properties,
        "required": required,
        "additionalProperties": false,
        "permissions": permissions,
    });
    if let (Some(item), Value::Object(keywords)) = (item.as_object_mut(), keywords) {
        item.extend(keywords);
    }
    let mut contract = contract_json(json!({}), Value::Null, json!({ "item": item }));
    contract["version"] = json!(version);
    contract
}

/// [`item_with`] no further keywords.
fn item(version: u32, properties: Value, required: &[&str], permissions: &Value) -> Value {
    item_with(version, properties, required, permissions, json!({}))
}

fn text(position: u32) -> Value {
    json!({ "type": "string", "maxLength": 20, "position": position })
}

/// A text required from contract version `since`.
fn text_since(position: u32, since: u32) -> Value {
    let mut text = text(position);
    text["requiredSince"] = json!(since);
    text
}

/// An object of texts required in it, the ones past `first_required` from the version beside
/// each.
fn object(position: u32, first_required: &str, added: &[(&str, u32)]) -> Value {
    let mut object = json!({
        "type": "object",
        "position": position,
        "properties": { first_required: text(0) },
        "required": [first_required],
        "additionalProperties": false,
    });
    for (index, (name, since)) in added.iter().enumerate() {
        object["properties"][*name] = text_since(index as u32 + 1, *since);
        object["required"]
            .as_array_mut()
            .expect("a list")
            .push(json!(name));
    }
    object
}

fn rule(roles: &str, action: &str, fields: &[&str]) -> Value {
    json!({ "roles": roles, "actions": [action], "fields": fields })
}

fn contract(contract: &Value) -> DataContract {
    let value = platform_value::to_value(contract).expect("the contract converts");
    DataContract::from_value(value, true, PlatformVersion::latest())
        .unwrap_or_else(|error| panic!("expected the contract to register: {error}"))
}

/// The errors of the update from `old` to `new`, the same whether the two are held as schemas
/// or, as a node holds them, as definitions.
fn update_errors(old: &Value, new: &Value) -> Vec<(u32, String)> {
    let latest = PlatformVersion::latest();
    let (old, new) = (contract(old), contract(new));
    let held = |contract: &DataContract| {
        contract
            .holding_definitions(latest)
            .expect("expected the schemas to read as definitions")
    };
    let errors = |old: &DataContract, new: &DataContract| -> Vec<(u32, String)> {
        old.validate_update(new, &BlockInfo::default(), latest)
            .expect("the update is judged")
            .errors
            .iter()
            .map(|error| (error.code(), error.to_string()))
            .collect()
    };
    let as_schemas = errors(&old, &new);
    assert_eq!(as_schemas, errors(&held(&old), &held(&new)));
    as_schemas
}

fn assert_accepted(old: &Value, new: &Value, because: &str) {
    assert_eq!(update_errors(old, new), vec![], "{because}");
}

/// The update is refused with one error, naming the type, the property at `path` and, as
/// `uncovered`, `"replace"` or the create rule that does not cover it.
fn assert_refused(old: &Value, new: &Value, path: &str, uncovered: &str, because: &str) {
    let errors = update_errors(old, new);
    let [(code, message)] = errors.as_slice() else {
        panic!("{because}: expected one error, got {errors:?}");
    };
    assert_eq!(*code, 10276, "{because}: {message}");
    for expected in [
        "Document type item".to_string(),
        format!("new required field '{path}' can not be added"),
        match uncovered {
            "replace" => {
                "no single rule of the type's permissions granting replace without a condition"
                    .to_string()
            }
            rule => format!("the rule \"{rule}\" of the type's permissions grants create"),
        },
        "Add it as optional".to_string(),
    ] {
        assert!(message.contains(&expected), "{because}: {message}");
    }
}

/// The update adding a required `category` to an `item` of a `title` and an optional `note`,
/// under `permissions`.
fn category_added(permissions: &Value) -> (Value, Value) {
    (
        item(
            1,
            json!({ "title": text(0), "note": text(1) }),
            &["title"],
            permissions,
        ),
        item(
            2,
            json!({ "title": text(0), "note": text(1), "category": text_since(2, 2) }),
            &["title", "category"],
            permissions,
        ),
    )
}

/// A named rule can never cover a top-level property that did not exist when it was written. One
/// `["*"]` replace rule is enough, whoever holds it, beside rules that name their fields. Every
/// create rule has to cover it, except one that could permit no create before either.
#[test]
fn should_need_all_fields_rules_to_add_a_required_property() {
    let dead_create = rule("$authenticated", "create", &["note"]);
    let named_create = rule("$authenticated", "create", &["title"]);
    let any_create = rule("$authenticated", "create", &["*"]);
    let named_replace = rule("$owner", "replace", &["title"]);
    let any_replace = rule("$contractOwner", "replace", &["*"]);

    for (permissions, uncovered) in [
        (
            json!({ "create": named_create, "edit": named_replace }),
            Some("replace"),
        ),
        (
            json!({ "create": any_create, "edit": named_replace }),
            Some("replace"),
        ),
        (
            json!({ "create": named_create, "edit": any_replace }),
            Some("create"),
        ),
        (json!({ "create": any_create, "edit": any_replace }), None),
        (
            json!({ "create": any_create, "edit": any_replace, "editTitle": named_replace }),
            None,
        ),
        (
            json!({ "create": any_create, "createTitle": named_create, "edit": any_replace }),
            Some("createTitle"),
        ),
        (
            json!({ "create": any_create, "createNote": dead_create, "edit": any_replace }),
            None,
        ),
    ] {
        let (old, new) = category_added(&permissions);
        let because = permissions.to_string();
        match uncovered {
            Some(uncovered) => assert_refused(&old, &new, "category", uncovered, &because),
            None => assert_accepted(&old, &new, &because),
        }
    }
}

/// A `when` may never hold for some of the stored documents, so a rule with one does not vouch for
/// them: a document it leaves out, which another rule could replace, could never be replaced
/// again. The owner check leaves some out too, for the contract owner every document of another.
/// Where every rule covers the property, each still permits what it did.
#[test]
fn should_not_take_a_conditional_replace_rule_for_every_stored_document() {
    let when = |mut rule: Value, when: Value| {
        rule["when"] = when;
        rule
    };
    let any = || rule("$owner", "replace", &["*"]);
    let named = || rule("$contractOwner", "replace", &["title"]);
    let titled = json!({ "equal": ["$old.title", { "const": "draft" }] });
    let own = json!({ "equal": ["$actorId", "$old.$ownerId"] });
    let any_of_contract_owner = || rule("$contractOwner", "replace", &["*"]);
    for (permissions, refused) in [
        (
            json!({ "edit": when(any(), titled.clone()), "title": named() }),
            true,
        ),
        // What a condition means is not judged, though every document has a replace meeting this one
        (
            json!({ "edit": when(any(), json!({ "equal": ["title", "$old.title"] })), "title": named() }),
            true,
        ),
        (
            json!({
                "edit": when(any_of_contract_owner(), own.clone()),
                "title": rule("$owner", "replace", &["title"])
            }),
            true,
        ),
        (json!({ "edit": when(any(), own) }), false),
        (
            json!({ "edit": when(any(), titled.clone()), "keep": any(), "title": named() }),
            false,
        ),
        (json!({ "edit": when(any(), titled.clone()) }), false),
        (
            json!({
                "edit": when(any(), titled.clone()),
                "other": when(any(), json!({ "notEqual": ["$old.title", { "const": "draft" }] }))
            }),
            false,
        ),
    ] {
        let (old, new) = category_added(&permissions);
        let because = permissions.to_string();
        if refused {
            assert_refused(&old, &new, "category", "replace", &because);
        } else {
            assert_accepted(&old, &new, &because);
        }
    }
}

/// An action no rule granted before the update is one the update takes nothing from.
#[test]
fn should_not_judge_an_action_no_rule_grants() {
    for permissions in [
        json!({}),
        json!({ "remove": { "roles": "$owner", "actions": ["delete"] } }),
        json!({ "create": rule("$authenticated", "create", &["*"]) }),
        json!({ "edit": rule("$owner", "replace", &["*"]) }),
    ] {
        let (old, new) = category_added(&permissions);
        assert_accepted(&old, &new, &permissions.to_string());
    }
}

/// An optional property asks nothing of a write, so it is added whatever the rules cover.
#[test]
fn should_add_an_optional_property_no_rule_covers() {
    let permissions = json!({
        "create": rule("$authenticated", "create", &["title"]),
        "edit": rule("$owner", "replace", &["title"]),
    });
    assert_accepted(
        &item(1, json!({ "title": text(0) }), &["title"], &permissions),
        &item(
            2,
            json!({ "title": text(0), "category": text(1) }),
            &["title"],
            &permissions,
        ),
        "an optional property",
    );
}

/// A member added inside an object is covered by a rule naming the object, at any depth, or by
/// `["*"]`. A create is not judged: it may leave the object out, or set it as before.
#[test]
fn should_need_a_replace_rule_covering_the_object_that_gains_a_required_member() {
    let deep = |added: &[(&str, u32)]| {
        json!({
            "type": "object",
            "position": 1,
            "properties": { "inner": object(0, "a", added) },
            "additionalProperties": false,
        })
    };
    for (fields, covered) in [
        (vec!["title"], false),
        (vec!["meta"], true),
        (vec!["*"], true),
    ] {
        let permissions = json!({
            "create": rule("$authenticated", "create", &["title"]),
            "edit": rule("$owner", "replace", &fields),
        });
        for (before, after, path) in [
            (
                object(1, "a", &[]),
                object(1, "a", &[("language", 2)]),
                "meta.language",
            ),
            (deep(&[]), deep(&[("language", 2)]), "meta.inner.language"),
        ] {
            let version = |version, meta| {
                item(
                    version,
                    json!({ "title": text(0), "meta": meta }),
                    &["title"],
                    &permissions,
                )
            };
            let (old, new) = (version(1, before), version(2, after));
            let because = format!("{path} under {fields:?}");
            if covered {
                assert_accepted(&old, &new, &because);
            } else {
                assert_refused(&old, &new, path, "replace", &because);
            }
        }
    }
}

/// No stored document holds an object the update adds, so what the object requires asks
/// nothing of one.
#[test]
fn should_add_an_optional_object_holding_required_members_no_rule_covers() {
    let permissions = json!({ "edit": rule("$owner", "replace", &["title"]) });
    assert_accepted(
        &item(1, json!({ "title": text(0) }), &["title"], &permissions),
        &item(
            2,
            json!({ "title": text(0), "meta": object(1, "a", &[("b", 2)]) }),
            &["title"],
            &permissions,
        ),
        "an optional object",
    );
}

/// Rules never combine: a document holding two objects that each gained a required member needs
/// one rule covering both, whether one update added the two members or two updates did. The
/// objects count only for an update that adds something required itself.
#[test]
fn should_need_one_rule_for_all_a_stored_document_may_have_to_set() {
    let version = |version, a: &[(&str, u32)], b: &[(&str, u32)], permissions: &Value| {
        item(
            version,
            json!({ "a": object(0, "x", a), "b": object(1, "x", b) }),
            &["a", "b"],
            permissions,
        )
    };
    let apart = json!({
        "editA": rule("$owner", "replace", &["a"]),
        "editB": rule("$owner", "replace", &["b"]),
    });
    let first = version(1, &[], &[], &apart);
    let second = version(2, &[("y", 2)], &[], &apart);
    assert_accepted(&first, &second, "one object, under its own rule");
    assert_refused(
        &first,
        &version(2, &[("y", 2)], &[("y", 2)], &apart),
        "a.y",
        "replace",
        "both objects in one update",
    );
    assert_refused(
        &second,
        &version(3, &[("y", 2)], &[("y", 3)], &apart),
        "b.y",
        "replace",
        "the second object in a second update",
    );
    assert_accepted(
        &second,
        &version(3, &[("y", 2), ("z", 3)], &[], &apart),
        "the first object again",
    );

    let together = json!({ "edit": rule("$owner", "replace", &["a", "b"]) });
    assert_accepted(
        &version(2, &[("y", 2)], &[], &together),
        &version(3, &[("y", 2)], &[("y", 3)], &together),
        "one rule naming both objects",
    );

    // A type an update added may start with members that carry `requiredSince`
    let started_so = version(3, &[("y", 2)], &[("y", 2)], &apart);
    let mut with_a_note = version(4, &[("y", 2)], &[("y", 2)], &apart);
    with_a_note["documentSchemas"]["item"]["properties"]["note"] = text(2);
    assert_accepted(&started_so, &with_a_note, "an optional property added");
}

/// The property named is one no rule covers, not one covered beside it.
#[test]
fn should_name_the_added_property_no_rule_covers() {
    let permissions = json!({ "edit": rule("$owner", "replace", &["meta"]) });
    assert_refused(
        &item(
            1,
            json!({ "meta": object(0, "x", &[]) }),
            &["meta"],
            &permissions,
        ),
        &item(
            2,
            json!({ "meta": object(0, "x", &[("y", 2)]), "category": text_since(1, 2) }),
            &["meta", "category"],
            &permissions,
        ),
        "category",
        "replace",
        "a covered member beside an uncovered property",
    );
}

/// The writer does not choose a generated property, so what has to be covered is the param it is
/// generated from: a member of an object a rule names, but no new top-level property. What an
/// earlier update added so counts with a later one.
#[test]
fn should_judge_a_generated_property_by_the_params_it_is_generated_from() {
    let generated = |position: u32, param: &str| {
        let mut generated = text_since(position, 2);
        generated["generatedFrom"] =
            json!({ "function": "sys.stringTransformations.lowercase", "params": [param] });
        generated
    };
    let with_optional = |name: &str| {
        let mut meta = object(0, "x", &[]);
        meta["properties"][name] = text(1);
        meta
    };
    let permissions = json!({
        "create": rule("$authenticated", "create", &["meta", "other"]),
        "editMeta": rule("$owner", "replace", &["meta"]),
        "editOther": rule("$owner", "replace", &["other"]),
    });
    let other = |added: &[(&str, u32)]| object(1, "x", added);
    let old = item(
        1,
        json!({ "meta": object(0, "x", &[]), "other": other(&[]) }),
        &["meta"],
        &permissions,
    );
    let from_a_member = item(
        2,
        json!({
            "meta": with_optional("label"),
            "other": other(&[]),
            "normalized": generated(2, "meta.label"),
        }),
        &["meta", "normalized"],
        &permissions,
    );
    assert_accepted(
        &old,
        &from_a_member,
        "generated from a member of a named object",
    );
    assert_refused(
        &old,
        &item(
            2,
            json!({
                "meta": object(0, "x", &[]),
                "other": other(&[]),
                "label": text(2),
                "normalized": generated(3, "label"),
            }),
            &["meta", "normalized"],
            &permissions,
        ),
        "normalized",
        "replace",
        "generated from a new top-level property",
    );
    assert_refused(
        &from_a_member,
        &item(
            3,
            json!({
                "meta": with_optional("label"),
                "other": other(&[("y", 3)]),
                "normalized": generated(2, "meta.label"),
            }),
            &["meta", "normalized"],
            &permissions,
        ),
        "other.y",
        "replace",
        "a document older than both updates has to set both objects",
    );
}

/// A property generated from a member the update adds to an object has every write set the object,
/// so a rule whose `when` needs the object absent could permit nothing any more, a replace or a
/// create alike. A `when` reading something else, or the stored version, still holds as it did. A
/// required member moves only whether its object is present, which `{}` is not: a `when` testing
/// that is not counted either, while one reading another member is.
#[test]
fn should_not_take_a_rule_whose_condition_reads_what_the_addition_moves() {
    let optional_label = json!({
        "type": "object",
        "position": 1,
        "properties": { "x": text(0), "label": text(1) },
        "required": ["x"],
        "additionalProperties": false,
    });
    let mut generated = text_since(2, 2);
    generated["generatedFrom"] =
        json!({ "function": "sys.stringTransformations.lowercase", "params": ["meta.label"] });
    let absent = json!({ "absent": "meta" });
    let reads_a_member = json!({ "equal": [{ "ifAbsent": ["meta.x", "a"] }, { "const": "a" }] });
    let reads_the_title = json!({ "equal": ["title", { "const": "a" }] });
    for (action, condition, refuses_generated, refuses_member) in [
        ("replace", absent.clone(), true, true),
        ("replace", reads_a_member.clone(), true, false),
        ("replace", json!({ "absent": "$old.meta" }), false, false),
        ("replace", reads_the_title.clone(), false, false),
        ("create", absent, true, true),
        ("create", reads_a_member, true, false),
        ("create", reads_the_title, false, false),
    ] {
        let uncovered = if action == "create" { "only" } else { action };
        let mut only = rule("$authenticated", action, &["*"]);
        only["when"] = condition;
        let permissions = json!({ "only": only });
        let because = permissions.to_string();
        let old = item(
            1,
            json!({ "title": text(0), "meta": object(1, "x", &[]) }),
            &["title"],
            &permissions,
        );
        let with_generated = item(
            2,
            json!({ "title": text(0), "meta": optional_label, "normalized": generated }),
            &["title", "normalized"],
            &permissions,
        );
        let with_member = item(
            2,
            json!({ "title": text(0), "meta": object(1, "x", &[("y", 2)]) }),
            &["title"],
            &permissions,
        );
        for (new, path, refused) in [
            (with_generated, "normalized", refuses_generated),
            (with_member, "meta.y", refuses_member),
        ] {
            if refused {
                assert_refused(&old, &new, path, uncovered, &because);
            } else {
                assert_accepted(&old, &new, &because);
            }
        }
    }
}

/// A required generated member may take its param from an object inside its own that a write could
/// leave out, so a `when` reading a value there is not counted, as it is beside a plain member.
#[test]
fn should_not_take_a_rule_whose_condition_reads_the_params_of_a_generated_member() {
    let permissions = json!({ "only": {
        "roles": "$owner",
        "actions": ["replace"],
        "fields": ["*"],
        "when": { "equal": [{ "ifAbsent": ["meta.inner.x", "a"] }, { "const": "a" }] }
    } });
    let version = |version, inner: Value, added: Option<Value>| {
        let mut meta = object(0, "a", &[]);
        meta["properties"]["inner"] = inner;
        if let Some(added) = added {
            meta["properties"]["added"] = added;
            meta["required"] = json!(["a", "added"]);
        }
        item(version, json!({ "meta": meta }), &["meta"], &permissions)
    };
    let inner = object(1, "x", &[]);
    let mut with_label = inner.clone();
    with_label["properties"]["label"] = text(1);
    let mut generated = text_since(2, 2);
    generated["generatedFrom"] = json!({
        "function": "sys.stringTransformations.lowercase",
        "params": ["meta.inner.label"]
    });
    let old = version(1, inner.clone(), None);
    assert_refused(
        &old,
        &version(2, with_label, Some(generated)),
        "meta.added",
        "replace",
        "a generated member",
    );
    assert_accepted(
        &old,
        &version(2, inner, Some(text_since(2, 2))),
        "a plain member",
    );
}

/// Every replace sends a required transient property, which counts as changed, so the rule that
/// covers an addition has to cover it too. A type whose replace rules leave it out had no replace
/// to lose.
#[test]
fn should_count_the_transient_properties_every_replace_sends() {
    let version = |version, added: &[(&str, u32)], permissions: &Value| {
        item_with(
            version,
            json!({ "title": text(0), "salt": text(1), "meta": object(2, "x", added) }),
            &["title", "salt"],
            permissions,
            json!({ "transient": ["salt"] }),
        )
    };
    for (fields, refused) in [
        // Only the title's rule could permit a replace, and it does not cover the member
        ([vec!["title", "salt"], vec!["meta"]], true),
        ([vec!["title"], vec!["meta", "salt"]], false),
        ([vec!["title"], vec!["meta"]], false),
    ] {
        let permissions = json!({
            "one": rule("$owner", "replace", &fields[0]),
            "other": rule("$owner", "replace", &fields[1]),
        });
        let (old, new) = (
            version(1, &[], &permissions),
            version(2, &[("y", 2)], &permissions),
        );
        let because = format!("{fields:?}");
        if refused {
            assert_refused(&old, &new, "meta.y", "replace", &because);
        } else {
            assert_accepted(&old, &new, &because);
        }
    }
}

/// `["*"]` leaves out the moderators' fields, and an update can require none: the list is fixed,
/// it names no required property, and a type declaring one gains no required member at all.
#[test]
fn should_keep_a_required_member_out_of_a_moderators_field() {
    let version = |version, added: &[(&str, u32)]| {
        let mut contract = item_with(
            version,
            json!({ "title": text(0), "verdict": object(1, "x", added) }),
            &["title"],
            &json!({ "edit": rule("$owner", "replace", &["*"]) }),
            json!({ "moderatorAbilities": { "changeFields": ["verdict"] } }),
        );
        contract["config"]["moderation"] =
            json!({ "moderators": { "$type": "contractOwner" }, "banlist": true });
        contract
    };
    let errors = update_errors(&version(1, &[]), &version(2, &[("y", 2)]));
    let [(10276, message)] = errors.as_slice() else {
        panic!("expected one refusal of the required member, got {errors:?}");
    };
    assert!(
        message.contains("a type whose moderators change"),
        "{message}"
    );
}

/// Protocol version 15 has no permissions and takes the update, as protocol version 16 does for
/// a type that declares none.
#[test]
fn should_add_a_required_property_to_a_type_without_permissions_at_either_protocol_version() {
    for protocol_version in [15, 16] {
        let platform_version = PlatformVersion::get(protocol_version).expect("a known version");
        let version = |contract: Value| {
            let mut contract = contract;
            contract["config"] = json!({ "$formatVersion": "2" });
            contract["documentSchemas"]["item"]
                .as_object_mut()
                .expect("the item's schema")
                .remove("permissions");
            let value = platform_value::to_value(contract).expect("the contract converts");
            DataContract::from_value(value, true, platform_version).expect("it registers")
        };
        let (old, new) = category_added(&json!({}));
        let result = version(old)
            .validate_update(&version(new), &BlockInfo::default(), platform_version)
            .expect("the update is judged");
        assert!(
            result.is_valid(),
            "at {protocol_version}: {:?}",
            result.errors
        );
    }
}
