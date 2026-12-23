//! Required additions checked independently of permission coverage.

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

fn accepted_at_version_15(old: &Value, new: &Value) {
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let parse = |value| {
        DataContract::from_value(platform_value::to_value(value).unwrap(), true, version)
            .expect("the contract registers")
    };
    let result = parse(old)
        .validate_update(&parse(new), &BlockInfo::default(), version)
        .expect("the update is judged");
    assert!(result.is_valid(), "{:?}", result.errors);
}

#[test]
fn should_allow_a_required_property_on_a_moderated_type_at_protocol_version_15() {
    let old = moderated(false);
    accepted_at_version_15(&old, &with_category(&old));
}

#[test]
fn should_refuse_a_required_property_when_only_create_is_granted_and_moderators_change_fields() {
    let mut old = moderated(true);
    old["config"]["$formatVersion"] = json!("3");
    old["documentSchemas"]["item"]["permissions"] = json!({
        "create": rule("$authenticated", "create", &["*"])
    });
    refused(
        &old,
        &with_category(&old),
        "category",
        "moderators change fields",
    );
}

#[test]
fn should_allow_declaring_a_field_already_required_by_a_legacy_moderated_type() {
    let mut old = moderated(true);
    old["documentSchemas"]["item"]["required"] = json!(["title", "category"]);
    let mut new = with_category(&old);
    new["documentSchemas"]["item"]["properties"]["category"] = text(3);
    let old = DataContract::from_value(
        platform_value::to_value(old).expect("the old contract converts"),
        true,
        PlatformVersion::get(14).expect("protocol version 14"),
    )
    .expect("protocol version 14 accepted undeclared required names");
    let result = old
        .validate_update(
            &contract(&new),
            &BlockInfo::default(),
            PlatformVersion::latest(),
        )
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

fn with_generated_category(old: &Value) -> Value {
    let mut new = with_category(old);
    let properties = &mut new["documentSchemas"]["item"]["properties"];
    properties["meta"]["properties"]["label"] = text(1);
    properties["category"] = normalized(3, "meta.label");
    properties["category"]["requiredSince"] = json!(2);
    new
}

#[test]
fn should_allow_immutable_additions_at_protocol_version_15() {
    let mut old = original();
    let mut new = with_category(&old);
    new["documentSchemas"]["item"]["immutable"] = json!(["category"]);
    accepted_at_version_15(&old, &new);
    old["documentSchemas"]["item"]["immutable"] = json!(["meta"]);
    accepted_at_version_15(&old, &with_generated_category(&old));
}

#[test]
fn should_allow_new_requirements_unrelated_to_an_immutable_property() {
    let mut old = original();
    old["documentSchemas"]["item"]["immutable"] = json!(["title"]);
    assert_accepted(&old, &with_category(&old), "only title is frozen");
    assert_accepted(&old, &with_generated_category(&old), "meta can change");
}

fn immutable_meta() -> [Value; 2] {
    [
        json!("meta"),
        json!({ "property": "meta", "when": { "present": "$old.meta" } }),
    ]
}

#[test]
fn should_refuse_generation_from_an_existing_optional_member_before_checking_immutability() {
    let mut old = original();
    let item = &mut old["documentSchemas"]["item"];
    item["properties"]["meta"]["properties"]["label"] = text(1);
    item["immutable"] = json!(["meta"]);
    let errors = update_errors(&old, &with_generated_category(&old));
    let [(40212, message)] = errors.as_slice() else {
        panic!("expected the existing-param refusal, got {errors:?}");
    };
    assert!(
        message.contains("generated from existing properties"),
        "{message}"
    );
}

#[test]
fn should_refuse_a_required_generated_property_when_its_new_param_is_immutable() {
    let old = original();
    let new = with_generated_category(&old);
    assert_accepted(&old, &new, "the replace can add the label");
    for entry in immutable_meta() {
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
    for entry in immutable_meta() {
        let mut old = original();
        old["documentSchemas"]["item"]["immutable"] = json!([entry]);
        let mut new = old.clone();
        new["version"] = json!(2);
        new["documentSchemas"]["item"]["properties"]["meta"] = object(2, "author", &[("label", 2)]);
        refused(&old, &new, "meta.label", "immutable");
        let meta = &mut new["documentSchemas"]["item"]["properties"]["meta"];
        meta["properties"]["label"] = text(1);
        meta["required"] = json!(["author"]);
        assert_accepted(&old, &new, "a stored object may omit the label");
    }
}

fn normalized(position: u32, param: &str) -> Value {
    let mut output = text(position);
    output["generatedFrom"] = json!({
        "function": "sys.stringTransformations.lowercase", "params": [param]
    });
    output
}

#[test]
fn should_refuse_a_required_param_of_an_immutable_generated_property() {
    let old = original();
    let mut new = old.clone();
    new["version"] = json!(2);
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["label"] = text_since(3, 2);
    item["properties"]["normalized"] = normalized(4, "label");
    item["required"] = json!(["title", "label"]);
    assert_accepted(&old, &new, "nothing is frozen");

    new["documentSchemas"]["item"]["immutable"] = json!(["normalized"]);
    accepted_at_version_15(&old, &new);
    refused(&old, &new, "normalized", "immutable");

    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["label"] = text(3);
    item["required"] = json!(["title"]);
    assert_accepted(&old, &new, "both may stay absent");
}

#[test]
fn should_refuse_an_immutable_output_sharing_a_param_with_a_required_output() {
    let old = original();
    let mut new = with_generated_category(&old);
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["normalized"] = normalized(3, "meta.label");
    item["properties"]["category"]["position"] = json!(4);
    item["immutable"] = json!([{ "property": "normalized", "when": { "present": "$old.title" } }]);
    refused(&old, &new, "normalized", "immutable");
}

#[test]
fn should_refuse_an_immutable_output_of_a_required_member_added_to_an_existing_object() {
    let old = original();
    let mut new = old.clone();
    new["version"] = json!(2);
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["meta"] = object(2, "author", &[("label", 2)]);
    item["properties"]["normalized"] = normalized(3, "meta.label");
    item["immutable"] = json!(["normalized"]);
    refused(&old, &new, "normalized", "immutable");
}

#[test]
fn should_allow_a_param_required_only_inside_a_new_optional_object() {
    let old = original();
    let mut new = old.clone();
    new["version"] = json!(2);
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["extra"] = object(3, "label", &[]);
    item["properties"]["normalized"] = normalized(4, "extra.label");
    item["immutable"] = json!(["normalized"]);
    assert_accepted(&old, &new, "a replace can omit extra entirely");
    let item = &mut new["documentSchemas"]["item"];
    item["properties"]["extra"]["requiredSince"] = json!(2);
    item["required"] = json!(["title", "extra"]);
    refused(&old, &new, "normalized", "immutable");
}
