//! Contract updates of a type with permissions, sent as transitions, and the writes that follow
//! them: a required property is added only where the rules, which are fixed, still let the type's
//! documents be written, and a property added later is covered by `["*"]` alone.

use super::*;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::PartialIdentity;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;

/// The first version of a contract whose `item` holds a `title`, a `curation` and a `meta`
/// object, listed by anyone and under `rules`, which may take the place of the rule for listing
/// (`anyoneLists`), beside the `editor` membership.
fn items(rules: serde_json::Value) -> serde_json::Value {
    let mut permissions = json!({
        "anyoneLists": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
    });
    if let (Some(permissions), serde_json::Value::Object(rules)) =
        (permissions.as_object_mut(), rules)
    {
        permissions.extend(rules);
    }
    contract_json(
        json!({ "editors": versioned_role(find_by_identity("editor")) }),
        serde_json::Value::Null,
        json!({
            "editor": membership_type(json!({}), json!({
                "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "item": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "title": { "type": "string", "maxLength": 63, "position": 0 },
                    "curation": { "type": "string", "maxLength": 10, "position": 1 },
                    "meta": {
                        "type": "object",
                        "position": 2,
                        "properties": {
                            "author": { "type": "string", "maxLength": 63, "position": 0 }
                        },
                        "required": ["author"],
                        "additionalProperties": false
                    }
                },
                "required": ["title", "curation", "meta"],
                "additionalProperties": false,
                "permissions": permissions
            }
        }),
    )
}

/// The next version of `contract`, its `item` changed by `change`.
fn updated(
    mut contract: serde_json::Value,
    change: impl FnOnce(&mut serde_json::Value),
) -> serde_json::Value {
    contract["version"] = json!(2);
    change(&mut contract["documentSchemas"]["item"]);
    contract
}

/// Adds a `category` the update requires.
fn requiring_a_category(item: &mut serde_json::Value) {
    item["properties"]["category"] =
        json!({ "type": "string", "maxLength": 20, "requiredSince": 2, "position": 3 });
    item["required"] = json!(["title", "curation", "meta", "category"]);
}

/// Adds a `language` the update requires in `meta`.
fn requiring_a_language(item: &mut serde_json::Value) {
    let meta = &mut item["properties"]["meta"];
    meta["properties"]["language"] =
        json!({ "type": "string", "maxLength": 8, "requiredSince": 2, "position": 1 });
    meta["required"] = json!(["author", "language"]);
}

fn meta(members: &[(&str, &str)]) -> Value {
    Value::Map(
        members
            .iter()
            .map(|(name, value)| (Value::from(*name), Value::from(*value)))
            .collect(),
    )
}

impl Setup {
    /// The contract owner sends the update to `contract_json`, which is what the setup writes
    /// under from then on when it is accepted.
    async fn update(
        &mut self,
        contract_json: serde_json::Value,
    ) -> StateTransitionsProcessingResult {
        let platform_version = PlatformVersion::latest();
        let value = to_value(contract_json).expect("the contract converts");
        let mut contract = DataContract::from_value(value, true, platform_version)
            .unwrap_or_else(|error| panic!("expected the new version to build: {error}"));
        contract.set_owner_id(self.contract_owner.id);
        let nonce = self.contract_owner.next_nonce();
        let owner = &self.contract_owner;
        let transition = DataContractUpdateTransition::new_from_data_contract(
            contract.clone(),
            &PartialIdentity {
                id: owner.id,
                loaded_public_keys: BTreeMap::from([(owner.key.id(), owner.key.clone())]),
                balance: None,
                revision: None,
                not_found_public_keys: Default::default(),
            },
            owner.key.id(),
            nonce,
            0,
            &owner.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the update transition");
        let result = process(&self.platform, &self.platform_state, &transition);
        if matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        ) {
            self.contract = contract;
        }
        result
    }

    /// The author's item, listed under the contract as it stands.
    async fn author_item(&mut self) -> Document {
        let (item, result) = self
            .create(
                Who::Author,
                "item",
                &[
                    ("title", "Ring".into()),
                    ("curation", "new".into()),
                    ("meta", meta(&[("author", "Ann")])),
                ],
            )
            .await;
        assert_successful(&result, "anyone lists an item");
        item
    }

    /// `who` replaces the item as it is stored now, with `changes` set.
    async fn edit(
        &mut self,
        who: Who,
        item: &Document,
        changes: &[(&str, Value)],
    ) -> StateTransitionsProcessingResult {
        let stored = self.stored("item", item.id()).expect("the stored item");
        self.replace(who, "item", &stored, changes).await
    }
}

/// The transition was refused, paid, with the error `code`, whose message holds `text`.
fn assert_refused_with(
    result: &StateTransitionsProcessingResult,
    code: u32,
    text: &str,
    because: &str,
) {
    match result.execution_results().as_slice() {
        [StateTransitionExecutionResult::PaidConsensusError { error, .. }] => {
            assert_eq!(error.code(), code, "{because}: {error}");
            assert!(error.to_string().contains(text), "{because}: {error}");
        }
        other => panic!("{because}: expected a paid refusal, got {other:?}"),
    }
}

/// A wildcard replace rule lets the owner set a category, but a moderator changing the
/// verdict has to leave it absent on older items.
#[tokio::test]
async fn should_refuse_a_required_property_when_moderators_change_fields() {
    let mut contract = items(json!({
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
    }));
    contract["config"]["moderation"] =
        json!({ "moderators": { "$type": "contractOwner" }, "banlist": true });
    let item = &mut contract["documentSchemas"]["item"];
    item["moderatorAbilities"] = json!({ "changeFields": ["verdict"] });
    item["properties"]["verdict"] = json!({ "type": "string", "maxLength": 20, "position": 3 });
    let mut setup = Setup::with_contract(contract.clone()).await;
    setup.author_item().await;
    let result = setup
        .update(updated(contract, |item| {
            requiring_a_category(item);
            item["properties"]["category"]["position"] = json!(4);
        }))
        .await;
    assert_refused_with(
        &result,
        10276,
        "moderators change fields",
        "a moderator cannot add category",
    );
}

#[tokio::test]
async fn should_refuse_freezing_a_required_property_or_its_generated_output() {
    for frozen in ["category", "normalized"] {
        let contract = items(json!({
            "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
        }));
        let mut setup = Setup::with_contract(contract.clone()).await;
        let item = setup.author_item().await;
        let result = setup
            .update(updated(contract, |item| {
                requiring_a_category(item);
                if frozen == "normalized" {
                    item["properties"]["normalized"] = json!({
                        "type": "string", "maxLength": 20, "position": 4,
                        "generatedFrom": {
                            "function": "sys.stringTransformations.lowercase", "params": ["category"]
                        }
                    });
                }
                item["immutable"] = json!([frozen]);
            }))
            .await;
        assert_refused_with(
            &result,
            10276,
            frozen,
            "a replace must set the frozen field",
        );
        let result = setup
            .edit(Who::Author, &item, &[("title", "Gold ring".into())])
            .await;
        assert_successful(&result, "the item still uses the previous contract");
    }
}

#[tokio::test]
async fn should_refuse_a_required_property_generated_from_an_immutable_object() {
    let mut contract = items(json!({
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
    }));
    contract["documentSchemas"]["item"]["immutable"] = json!(["meta"]);
    let mut setup = Setup::with_contract(contract.clone()).await;
    let item = setup.author_item().await;
    let result = setup
        .update(updated(contract, |item| {
            requiring_a_category(item);
            item["properties"]["meta"]["properties"]["label"] =
                json!({ "type": "string", "maxLength": 20, "position": 1 });
            item["properties"]["category"]["generatedFrom"] = json!({
                "function": "sys.stringTransformations.lowercase", "params": ["meta.label"]
            });
        }))
        .await;
    assert_refused_with(
        &result,
        10276,
        "meta.label",
        "a replace cannot add the label",
    );
    let result = setup
        .edit(Who::Author, &item, &[("title", "Gold ring".into())])
        .await;
    assert_successful(&result, "the stored item can still be replaced");
}

/// A create rule naming its fields could permit no create once a property it does not cover is
/// required, so the update is refused though another rule covers it, and anyone still lists.
#[tokio::test]
async fn should_refuse_an_update_requiring_a_property_a_create_rule_does_not_cover() {
    let named_create = items(json!({
        "anyoneLists": {
            "roles": "$authenticated",
            "actions": ["create"],
            "fields": ["title", "curation", "meta"]
        },
        "editorsList": { "roles": "@editors", "actions": ["create"], "fields": ["*"] },
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
    }));
    let mut setup = Setup::with_contract(named_create.clone()).await;
    let result = setup
        .update(updated(named_create, requiring_a_category))
        .await;
    assert_refused_with(
        &result,
        10276,
        "the rule \"anyoneLists\" of the type's permissions grants create",
        "the rule for listing does not cover the category",
    );
    setup.author_item().await;
}

/// Every replace rule names its fields, so none covers a property added later: the update
/// requiring one is refused, paid, and the stored items stay as writable as they were.
#[tokio::test]
async fn should_refuse_an_update_requiring_a_property_no_replace_rule_covers() {
    let named = items(json!({
        "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] },
        "editorsReview": { "roles": "@editors", "actions": ["replace"], "fields": ["curation"] }
    }));
    let mut setup = Setup::with_contract(named.clone()).await;
    let item = setup.author_item().await;

    let result = setup.update(updated(named, requiring_a_category)).await;
    assert_refused_with(
        &result,
        10276,
        "new required field 'category' can not be added",
        "no replace rule covers the category",
    );

    let result = setup
        .edit(Who::Author, &item, &[("title", "Gold ring".into())])
        .await;
    assert_successful(&result, "the owner still edits the title");
    let result = setup
        .edit(Who::Editor, &item, &[("curation", "cleared".into())])
        .await;
    assert_successful(&result, "the editor still reviews the item");
}

/// A rule covering the property only for some of the stored items leaves the others behind: the
/// owner may edit an item that is not new, while the contract owner may retitle any. The update is
/// refused, and an item the owner's rule leaves out is still written.
#[tokio::test]
async fn should_refuse_an_update_requiring_a_property_covered_only_under_a_condition() {
    let conditional = items(json!({
        "ownerEdits": {
            "roles": "$owner",
            "actions": ["replace"],
            "fields": ["*"],
            "when": { "notEqual": ["$old.curation", { "const": "new" }] }
        },
        "contractOwnerRetitles": {
            "roles": "$contractOwner",
            "actions": ["replace"],
            "fields": ["title"]
        }
    }));
    let mut setup = Setup::with_contract(conditional.clone()).await;
    let item = setup.author_item().await;
    let result = setup
        .update(updated(conditional, requiring_a_category))
        .await;
    assert_refused_with(
        &result,
        10276,
        "granting replace without a condition",
        "the owner's rule does not cover a new item",
    );

    let title = [("title", Value::from("Gold ring"))];
    let result = setup.edit(Who::Author, &item, &title).await;
    assert_not_permitted(
        &result,
        DocumentActionRefusal::NotPermitted,
        "the owner's rule leaves out a new item",
    );
    let result = setup.edit(Who::ContractOwner, &item, &title).await;
    assert_successful(&result, "the contract owner still retitles it");
}

/// The owner's `["*"]` covers the property added later, so the update is taken. An editor whose
/// rule names its fields can not write an item stored before until the owner has set the property
/// on it, and can again after.
#[tokio::test]
async fn should_take_an_update_requiring_a_property_an_all_fields_rule_covers() {
    let all_fields = items(json!({
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
        "editorsReview": { "roles": "@editors", "actions": ["replace"], "fields": ["curation"] }
    }));
    let mut setup = Setup::with_contract(all_fields.clone()).await;
    let item = setup.author_item().await;

    let result = setup
        .update(updated(all_fields, requiring_a_category))
        .await;
    assert_successful(&result, "the owner's rule covers the category");

    let review = ("curation", Value::from("cleared"));
    let result = setup.edit(Who::Editor, &item, &[review.clone()]).await;
    assert_refused_with(&result, 10101, "category", "the item lacks the category");
    let result = setup
        .edit(
            Who::Editor,
            &item,
            &[review.clone(), ("category", "jewels".into())],
        )
        .await;
    assert_not_permitted(
        &result,
        DocumentActionRefusal::NotPermitted,
        "the only rule covering the category is the owner's",
    );

    let result = setup
        .edit(Who::Author, &item, &[("category", "jewels".into())])
        .await;
    assert_successful(&result, "the owner sets the category");
    let result = setup.edit(Who::Editor, &item, &[review]).await;
    assert_successful(&result, "the editor reviews the item again");

    let stored = setup.stored("item", item.id()).expect("the stored item");
    assert_eq!(stored.get("category"), Some(&Value::from("jewels")));
    assert_eq!(stored.get("curation"), Some(&Value::from("cleared")));
}

/// A member the update requires inside an object is covered by a rule naming the object: without
/// one the update is refused, and with one the rule's holder sets the member.
#[tokio::test]
async fn should_take_an_update_requiring_a_member_only_where_a_replace_rule_covers_its_object() {
    let title_only = items(json!({
        "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] }
    }));
    let mut setup = Setup::with_contract(title_only.clone()).await;
    let result = setup
        .update(updated(title_only, requiring_a_language))
        .await;
    assert_refused_with(
        &result,
        10276,
        "new required field 'meta.language' can not be added",
        "no replace rule covers meta",
    );

    let with_meta = items(json!({
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["title", "meta"] }
    }));
    let mut setup = Setup::with_contract(with_meta.clone()).await;
    let item = setup.author_item().await;
    let result = setup.update(updated(with_meta, requiring_a_language)).await;
    assert_successful(&result, "the owner's rule covers meta");

    let title = ("title", Value::from("Gold ring"));
    let result = setup.edit(Who::Author, &item, &[title.clone()]).await;
    assert_refused_with(
        &result,
        10101,
        "language",
        "the item's meta lacks the member",
    );
    let full = meta(&[("author", "Ann"), ("language", "en")]);
    let result = setup
        .edit(Who::Author, &item, &[title, ("meta", full.clone())])
        .await;
    assert_successful(&result, "the owner sets the member");
    let stored = setup.stored("item", item.id()).expect("the stored item");
    assert_eq!(stored.get("meta"), Some(&full));
}

/// An optional property may be added whatever the rules cover. Nobody can ever write it where
/// every rule names its fields; where a rule covers `["*"]` the grant widens to it by itself.
#[tokio::test]
async fn should_let_only_an_all_fields_rule_write_an_optional_property_added_later() {
    let with_a_note = |item: &mut serde_json::Value| {
        item["properties"]["note"] = json!({ "type": "string", "maxLength": 63, "position": 3 });
    };
    let note = [("note", Value::from("rare"))];

    let named = items(json!({
        "anyoneLists": {
            "roles": "$authenticated",
            "actions": ["create"],
            "fields": ["title", "curation", "meta"]
        },
        "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] },
        "editorsReview": { "roles": "@editors", "actions": ["replace"], "fields": ["curation"] }
    }));
    let mut setup = Setup::with_contract(named.clone()).await;
    let item = setup.author_item().await;
    let result = setup.update(updated(named, with_a_note)).await;
    assert_successful(&result, "an optional property is added");
    for who in [Who::Author, Who::Editor] {
        let result = setup.edit(who, &item, &note).await;
        assert_not_permitted(
            &result,
            DocumentActionRefusal::FieldsNotGranted,
            "no replace rule covers the note",
        );
    }
    let [note_property] = note.clone();
    let (_, result) = setup
        .create(
            Who::Author,
            "item",
            &[
                ("title", "Ring".into()),
                ("curation", "new".into()),
                ("meta", meta(&[("author", "Ann")])),
                note_property,
            ],
        )
        .await;
    assert_not_permitted(
        &result,
        DocumentActionRefusal::FieldsNotGranted,
        "no create rule covers the note",
    );

    let all_fields = items(json!({
        "editorsFix": { "roles": "@editors", "actions": ["replace"], "fields": ["*"] }
    }));
    let mut setup = Setup::with_contract(all_fields.clone()).await;
    let item = setup.author_item().await;
    let result = setup.update(updated(all_fields, with_a_note)).await;
    assert_successful(&result, "an optional property is added");
    let result = setup.edit(Who::Editor, &item, &note).await;
    assert_successful(
        &result,
        "the editors' grant covers a property added after it",
    );
}

/// Protocol version 15 has no permissions: an update requiring a property is taken, and the owner
/// sets it on a document stored before.
#[tokio::test]
async fn should_take_an_update_requiring_a_property_at_protocol_version_15() {
    let platform_version = PlatformVersion::get(15).expect("protocol version 15");
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .build_with_mock_rpc()
        .set_genesis_state();
    let platform_state = platform.state.load_full();
    let (owner, signer, key) = setup_identity(&mut platform, 9701, dash_to_credits!(1.0));
    let contract_of = |contract: serde_json::Value| {
        let mut contract = contract;
        contract["config"] = json!({ "$formatVersion": "2" });
        let schemas = contract["documentSchemas"]
            .as_object_mut()
            .expect("the document schemas");
        schemas.remove("editor");
        schemas["item"]
            .as_object_mut()
            .expect("the item's schema")
            .remove("permissions");
        let value = to_value(contract).expect("the contract converts");
        let mut contract = DataContract::from_value(value, true, platform_version)
            .unwrap_or_else(|error| panic!("expected the contract to build: {error}"));
        contract.set_owner_id(owner.id());
        contract
    };
    let first = contract_of(items(json!({})));
    let second = contract_of(updated(items(json!({})), requiring_a_category));
    platform
        .drive
        .apply_contract(
            &first,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let mut rng = StdRng::seed_from_u64(9700);
    let (mut item, result) = create_document(
        &platform,
        &platform_state,
        &first,
        "item",
        &[
            ("title", "Ring".into()),
            ("curation", "new".into()),
            ("meta", meta(&[("author", "Ann")])),
        ],
        owner.id(),
        &key,
        2,
        &signer,
        &mut rng,
        platform_version,
    )
    .await;
    assert_successful(&result, "the owner lists an item");

    let update = DataContractUpdateTransition::new_from_data_contract(
        second.clone(),
        &owner.clone().into_partial_identity_info(),
        key.id(),
        3,
        0,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("expected the update transition");
    let result = process_and_commit(&platform, &platform_state, &update, platform_version);
    assert_successful(&result, "the update is taken as before");

    item.set("category", "jewels".into());
    item.increment_revision().expect("revision increments");
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        item,
        second
            .document_type_for_name("item")
            .expect("the item type"),
        &key,
        4,
        0,
        None,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("expected the replace transition");
    let result = process_and_commit(&platform, &platform_state, &replace, platform_version);
    assert_successful(&result, "the owner sets the category");
}
