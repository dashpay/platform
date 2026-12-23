//! Updates of a type without permissions, including one stored before protocol version 16.

use super::*;

/// A type with a required title, an optional verdict and an object holding an author.
fn original() -> Value {
    let mut contract = contract_json(
        json!({}),
        Value::Null,
        json!({
            "item": {
                "type": "object",
                "documentsMutable": true,
                "properties": {
                    "title": text(0),
                    "verdict": text(1),
                    "meta": object(2, "author", &[]),
                },
                "required": ["title"],
                "additionalProperties": false,
            }
        }),
    );
    contract["config"] = json!({ "$formatVersion": "2" });
    contract
}

fn with_category(old: &Value) -> Value {
    let mut new = old.clone();
    new["version"] = json!(2);
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["category"] = text_since(3, 2);
    item["required"] = json!(["title", "category"]);
    new
}

fn moderated(mutable: bool) -> Value {
    let mut old = original();
    old["config"]["moderation"] =
        json!({ "moderators": { "$type": "contractOwner" }, "banlist": true });
    let item = &mut old["documentSchemas"]["item"];
    item["documentsMutable"] = json!(mutable);
    item["moderatorAbilities"] = json!({ "changeFields": ["verdict"] });
    old
}

fn refused(old: &Value, new: &Value, field: &str, reason: &str) {
    let errors = update_errors(old, new);
    let [(10276, message)] = errors.as_slice() else {
        panic!("expected one refusal of {field}, got {errors:?}");
    };
    assert!(
        message.contains(field) && message.contains(reason),
        "{message}"
    );
}

#[test]
fn should_allow_a_required_property_on_a_moderated_type_at_protocol_version_15() {
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let parse = |value| {
        DataContract::from_value(platform_value::to_value(value).unwrap(), true, version)
            .expect("the contract registers")
    };
    let old = moderated(false);
    let new = with_category(&old);
    let result = parse(old)
        .validate_update(&parse(new), &BlockInfo::default(), version)
        .expect("the update is judged");
    assert!(result.is_valid(), "{:?}", result.errors);
}

#[test]
fn should_allow_only_optional_additions_when_moderators_change_fields() {
    for mutable in [true, false] {
        let old = moderated(mutable);
        let mut new = with_category(&old);
        refused(&old, &new, "category", "moderators change fields");
        let item = &mut new["documentSchemas"]["item"];
        item["properties"]["category"] = text(3);
        item["required"] = json!(["title"]);
        assert_accepted(&old, &new, "a moderator need not add an optional property");
    }
    let mut old = moderated(true);
    old["documentSchemas"]["item"]["moderatorAbilities"] = json!({ "delete": true });
    assert_accepted(&old, &with_category(&old), "moderators can only delete");
}

#[test]
fn should_refuse_freezing_a_required_property_only_in_the_update_that_adds_it() {
    let old = original();
    let new = with_category(&old);
    assert_accepted(&old, &new, "category can be set");
    for entry in [
        json!("category"),
        json!({
            "property": "category", "when": { "present": "$old.category" }
        }),
    ] {
        let mut frozen = new.clone();
        frozen["documentSchemas"]["item"]["immutable"] = json!([entry]);
        refused(&old, &frozen, "category", "immutable");
        frozen["version"] = json!(3);
        assert_accepted(&new, &frozen, "a later update may freeze category");
    }
}

#[test]
fn should_refuse_a_required_generated_property_when_its_new_param_is_immutable() {
    let old = original();
    let mut new = with_category(&old);
    let properties = &mut new["documentSchemas"]["item"]["properties"];
    properties["meta"]["properties"]["label"] = text(1);
    properties["category"]["generatedFrom"] = json!({
        "function": "sys.stringTransformations.lowercase", "params": ["meta.label"]
    });
    assert_accepted(&old, &new, "the replace can add the label");
    for entry in [
        json!("meta"),
        json!({
            "property": "meta", "when": { "present": "$old.meta" }
        }),
    ] {
        let mut frozen = old.clone();
        let mut updated = new.clone();
        for contract in [&mut frozen, &mut updated] {
            contract["documentSchemas"]["item"]["immutable"] = json!([entry]);
        }
        refused(&frozen, &updated, "category", "meta.label");
        let item = &mut updated["documentSchemas"]["item"];
        item["required"] = json!(["title"]);
        item["properties"]["category"]
            .as_object_mut()
            .unwrap()
            .remove("requiredSince");
        assert_accepted(&frozen, &updated, "both label and category may stay absent");
    }
}

#[test]
fn should_refuse_a_required_member_of_an_immutable_object() {
    let mut old = original();
    old["documentSchemas"]["item"]["immutable"] = json!(["meta"]);
    let mut new = old.clone();
    new["version"] = json!(2);
    new["documentSchemas"]["item"]["properties"]["meta"] = object(2, "author", &[("label", 2)]);
    refused(&old, &new, "meta.label", "immutable");
    let meta = &mut new["documentSchemas"]["item"]["properties"]["meta"];
    meta["properties"]["label"] = text(1);
    meta["required"] = json!(["author"]);
    assert_accepted(&old, &new, "a stored object may omit the label");
}
