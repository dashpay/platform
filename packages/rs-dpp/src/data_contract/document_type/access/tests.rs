use super::*;
use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use crate::data_contract::document_type::permissions::{DocumentAction, PermissionFields};
use crate::system_data_contracts::{load_system_data_contract, SystemDataContract};
use crate::tests::fixtures::document_permissions::{contract_json, forum, marketplace};
use platform_value::platform_value;
use serde_json::{json, Value as JsonValue};

/// A contract of `document_schemas`, registered under full validation at the latest protocol
/// version, its config declaring no roles.
fn contract(document_schemas: JsonValue) -> DataContract {
    contract_of(contract_json(json!({}), JsonValue::Null, document_schemas))
}

fn contract_of(json: JsonValue) -> DataContract {
    DataContract::from_json(json, true, PlatformVersion::latest()).expect("the contract registers")
}

fn access(contract: &DataContract, document_type: &str) -> DocumentTypeAccess {
    DocumentTypeAccess::of(contract, document_type, PlatformVersion::latest())
        .expect("the access view")
}

fn rule_names(access: &DocumentTypeAccess) -> Vec<&str> {
    access.rules.keys().map(String::as_str).collect()
}

fn subjects(access: &DocumentTypeAccess, rule: &str) -> Vec<String> {
    access.rules[rule]
        .rule
        .subjects
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// A type whose documents anyone creates and whose owner replaces, deletes, transfers and
/// reprices.
fn note(extra: JsonValue) -> JsonValue {
    let mut note = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "transferable": 1,
        "tradeMode": 1,
        "properties": { "message": { "type": "string", "maxLength": 64, "position": 0 } },
        "additionalProperties": false
    });
    if let (Some(note), JsonValue::Object(extra)) = (note.as_object_mut(), extra) {
        note.extend(extra);
    }
    note
}

/// A profile type of which each identity holds at most one, found by its owner.
fn profile() -> JsonValue {
    json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byOwner", "properties": [{ "$ownerId": "asc" }], "unique": true }],
        "properties": { "name": { "type": "string", "maxLength": 32, "position": 0 } },
        "additionalProperties": false
    })
}

/// A post only someone with a profile writes, as `ownerRefersTo` in membership form.
fn post(extra: JsonValue) -> JsonValue {
    let mut post = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "ownerRefersTo": {
            "type": "deletableDocument",
            "documentType": "profile",
            "findBy": { "$ownerId": "." }
        },
        "properties": { "text": { "type": "string", "maxLength": 280, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false
    });
    if let (Some(post), JsonValue::Object(extra)) = (post.as_object_mut(), extra) {
        post.extend(extra);
    }
    post
}

#[test]
fn should_give_a_type_without_access_keywords_the_owners_rules() {
    let contract = contract(json!({ "note": note(json!({})) }));
    let access = access(&contract, "note");

    assert_eq!(access.source, AccessRulesSource::Shortcuts);
    assert_eq!(
        rule_names(&access),
        [
            "anyoneBuys",
            "anyoneCreates",
            "ownerDeletes",
            "ownerEdits",
            "ownerPrices",
            "ownerTransfers"
        ]
    );
    assert_eq!(subjects(&access, "anyoneCreates"), ["$authenticated"]);
    assert_eq!(subjects(&access, "ownerEdits"), ["$owner"]);
    assert_eq!(subjects(&access, "anyoneBuys"), ["$authenticated"]);
    let create = &access.rules["anyoneCreates"].rule;
    assert_eq!(create.actions, BTreeSet::from([DocumentAction::Create]));
    assert_eq!(create.fields, Some(PermissionFields::All));
    // Only a create or a replace names the fields it covers
    assert_eq!(access.rules["ownerDeletes"].rule.fields, None);
    assert!(access.rules.values().all(|rule| rule.when.is_none()));
    assert!(access.roles.is_empty());
    assert!(access.without_rule_equivalent.is_empty());
    assert!(access.writer_reads.is_empty());
    assert!(access.moderator_abilities.is_empty());
}

/// Each rule appears only where the type has the capability.
#[test]
fn should_grant_only_what_the_type_can_do() {
    let contract = contract(json!({
        "record": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": { "text": { "type": "string", "maxLength": 64, "position": 0 } },
            "additionalProperties": false
        }
    }));
    assert_eq!(rule_names(&access(&contract, "record")), ["anyoneCreates"]);
}

#[test]
fn should_follow_the_creation_restriction_mode() {
    let contract = contract(json!({
        "ownerOnly": note(json!({ "creationRestrictionMode": 1 })),
        "closed": note(json!({ "creationRestrictionMode": 2 })),
    }));

    let owner_only = access(&contract, "ownerOnly");
    assert!(owner_only.rules.contains_key("contractOwnerCreates"));
    assert!(!owner_only.rules.contains_key("anyoneCreates"));
    assert_eq!(
        subjects(&owner_only, "contractOwnerCreates"),
        ["$contractOwner"]
    );

    let closed = access(&contract, "closed");
    assert!(closed
        .rules
        .values()
        .all(|rule| !rule.rule.grants(DocumentAction::Create)));
    assert!(closed.rules.contains_key("ownerEdits"));
}

/// "Only someone with a profile may write" becomes a role the create rule names, and a replace
/// rule naming it carries the owner check; delete stays the owner's.
#[test]
fn should_map_an_owner_reference_in_membership_form_to_a_role() {
    let contract = contract(json!({ "profile": profile(), "post": post(json!({})) }));
    let access = access(&contract, "post");

    assert_eq!(access.source, AccessRulesSource::Shortcuts);
    assert!(access.without_rule_equivalent.is_empty());
    assert_eq!(
        rule_names(&access),
        ["memberOwnerEdits", "membersCreate", "ownerDeletes"]
    );
    assert_eq!(subjects(&access, "membersCreate"), ["@ownerRefersTo"]);
    assert_eq!(subjects(&access, "memberOwnerEdits"), ["@ownerRefersTo"]);
    assert_eq!(subjects(&access, "ownerDeletes"), ["$owner"]);
    assert_eq!(
        access.rules["memberOwnerEdits"].when,
        Some(platform_value!({ "equal": ["$actorId", "$old.$ownerId"] }))
    );
    assert!(access.rules["memberOwnerEdits"].rule.when.is_some());

    let role = &access.roles["ownerRefersTo"];
    assert_eq!(role.stands_for, Some(WriterReferenceKeyword::OwnerRefersTo));
    // As `config.roles` would declare it: no `type`, the writer named `$actorId`
    let expected: ContractRole = serde_json::from_value(json!({
        "$formatVersion": "0",
        "documentType": "profile",
        "findBy": { "$ownerId": "$actorId" }
    }))
    .expect("a role");
    assert_eq!(role.declaration, expected);
}

/// A role reads the stored document on every action, so a reference reading a property of the
/// document that can change has no rule equivalent and keeps deciding as it is.
#[test]
fn should_leave_a_membership_reading_a_changeable_property_without_rules() {
    let contract = contract(json!({
        "member": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "indices": [{
                "name": "byGroupAndIdentity",
                "properties": [{ "groupId": "asc" }, { "identityId": "asc" }],
                "unique": true
            }],
            "properties": {
                "groupId": { "type": "identifier", "position": 0 },
                "identityId": { "type": "identifier", "position": 1 }
            },
            "required": ["groupId", "identityId"],
            "additionalProperties": false
        },
        "post": {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "ownerRefersTo": {
                "type": "permanentDocument",
                "documentType": "member",
                "findBy": { "groupId": "groupId", "identityId": "." }
            },
            "properties": {
                "groupId": { "type": "identifier", "position": 0 },
                "text": { "type": "string", "maxLength": 280, "position": 1 }
            },
            "required": ["groupId", "text"],
            "additionalProperties": false
        }
    }));
    let access = access(&contract, "post");

    assert!(access.roles.is_empty());
    assert_eq!(access.without_rule_equivalent.len(), 1);
    let without = &access.without_rule_equivalent[0];
    assert_eq!(without.keyword, WriterReferenceKeyword::OwnerRefersTo);
    assert!(
        without.reason.contains("\"groupId\"") && without.reason.contains("may change"),
        "{}",
        without.reason
    );
    // The rules shown are the owner's, beside which the reference keeps deciding
    assert_eq!(
        rule_names(&access),
        ["anyoneCreates", "ownerDeletes", "ownerEdits"]
    );
}

/// The subjects of one rule are alternatives: "the contract owner, holding the role" is no
/// rule.
#[test]
fn should_leave_a_membership_beside_contract_owner_creation_without_rules() {
    let contract = contract(json!({
        "profile": profile(),
        "post": post(json!({ "creationRestrictionMode": 1 })),
    }));
    let access = access(&contract, "post");

    assert!(access.roles.is_empty());
    assert_eq!(access.without_rule_equivalent.len(), 1);
    assert!(access.without_rule_equivalent[0]
        .reason
        .contains("creationRestrictionMode"));
    assert_eq!(
        rule_names(&access),
        ["contractOwnerCreates", "ownerDeletes", "ownerEdits"]
    );
}

/// A commitment binds the content, not a person: it stays as data, read beside the rules.
#[test]
fn should_list_a_commitment_reference_as_a_data_keyword_reading_the_writer() {
    let version = PlatformVersion::latest();
    let dpns = load_system_data_contract(SystemDataContract::DPNS, version).expect("DPNS");
    let access = access(&dpns, "domain");

    assert_eq!(access.source, AccessRulesSource::Shortcuts);
    assert!(access.roles.is_empty());
    assert!(access.without_rule_equivalent.is_empty());
    assert!(
        access.writer_reads.contains(&WriterRead {
            keyword: WriterReadKeyword::CreatorRefersTo,
            path: "$creatorId".to_string(),
        }),
        "{:?}",
        access.writer_reads
    );
}

#[test]
fn should_list_the_data_keywords_that_read_the_writer() {
    let contract = contract(json!({
        "message": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "recipientId": {
                    "type": "identifier",
                    "distinctFrom": "$ownerId",
                    "position": 0
                },
                "replyTo": {
                    "type": "identifier",
                    "refersTo": {
                        "type": "deletableDocument",
                        "documentType": "message",
                        "where": { "$ownerId": "$ownerId" }
                    },
                    "position": 1
                },
                "senderKeyId": {
                    "type": "u32",
                    "minimum": 0,
                    "maximum": 4294967295u32,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" },
                    "position": 2
                },
                "recipientKeyId": { "type": "u32", "minimum": 0, "maximum": 4294967295u32, "position": 3 },
                "note": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 64,
                    "encryptedFor": {
                        "recipient": "$ownerId",
                        "recipientKey": "recipientKeyId",
                        "senderKey": "senderKeyId",
                        "scheme": "ecdh-secp256k1-aes256-cbc"
                    },
                    "position": 4
                }
            },
            "required": ["recipientId", "senderKeyId", "recipientKeyId"],
            "additionalProperties": false,
            "propertyConstraints": {
                "notToSelf": { "notEqual": ["recipientId", "$ownerId"] }
            }
        }
    }));
    let access = access(&contract, "message");
    let reads: Vec<(WriterReadKeyword, &str)> = access
        .writer_reads
        .iter()
        .map(|read| (read.keyword, read.path.as_str()))
        .collect();
    for expected in [
        (WriterReadKeyword::RefersTo, "replyTo"),
        (WriterReadKeyword::IdentityProperty, "senderKeyId"),
        (WriterReadKeyword::DistinctFrom, "recipientId"),
        (WriterReadKeyword::EncryptedForRecipient, "note"),
        (WriterReadKeyword::PropertyConstraints, "notToSelf"),
    ] {
        assert!(reads.contains(&expected), "{expected:?} in {reads:?}");
    }
    assert_eq!(reads.len(), 5, "{reads:?}");
}

/// On a type with permissions the declared rules decide, each `when` as the schema writes it,
/// beside the roles of the config they name.
#[test]
fn should_give_a_type_with_permissions_its_declared_rules_and_roles() {
    let forum = contract_of(forum());
    let posts = access(&forum, "posts");

    assert_eq!(posts.source, AccessRulesSource::Permissions);
    assert_eq!(
        rule_names(&posts),
        [
            "authorDeletes",
            "authorEdits",
            "editorsFixTags",
            "membersPost"
        ]
    );
    assert_eq!(subjects(&posts, "membersPost"), ["@member"]);
    assert_eq!(
        posts.roles.keys().map(String::as_str).collect::<Vec<_>>(),
        ["member", "tagEditor"]
    );
    let declared_roles = forum.config().roles().expect("the forum declares roles");
    for (name, role) in &posts.roles {
        assert_eq!(role.stands_for, None);
        assert_eq!(&role.declaration, &declared_roles[name]);
    }
    assert!(posts.without_rule_equivalent.is_empty());
    assert!(posts.moderator_abilities.delete);
    assert!(posts.moderator_abilities.delete_keeps_record);

    let report = access(&forum, "report");
    assert_eq!(
        report.moderator_abilities.change_fields,
        BTreeSet::from(["resolution".to_string(), "status".to_string()])
    );
    assert!(!report.moderator_abilities.delete);

    let marketplace = contract_of(marketplace());
    let item = access(&marketplace, "item");
    assert_eq!(
        item.rules["anyoneLists"].when,
        Some(platform_value!({ "equal": ["curation", { "const": "unreviewed" }] }))
    );
    assert_eq!(item.rules["ownerEditsTitle"].when, None);
}

/// A version without document permissions has no roles: a membership keeps deciding as it is.
#[test]
fn should_derive_no_role_where_the_protocol_version_has_no_permissions() {
    let contract = contract(json!({ "profile": profile(), "post": post(json!({})) }));
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let access = DocumentTypeAccess::of(&contract, "post", version).expect("the access view");

    assert!(access.roles.is_empty());
    assert_eq!(access.without_rule_equivalent.len(), 1);
    assert!(access.without_rule_equivalent[0]
        .reason
        .contains("protocol version 15"));
}

#[test]
fn should_refuse_a_type_the_contract_does_not_hold() {
    let contract = contract(json!({ "note": note(json!({})) }));
    assert!(DocumentTypeAccess::of(&contract, "missing", PlatformVersion::latest()).is_err());
}

/// A role no rule names is not listed: here nothing is created or replaced.
#[test]
fn should_list_no_role_that_no_rule_names() {
    let contract = contract(json!({
        "profile": profile(),
        "post": post(json!({ "creationRestrictionMode": 2, "documentsMutable": false })),
    }));
    let access = access(&contract, "post");

    assert!(access.roles.is_empty());
    assert!(access.without_rule_equivalent.is_empty());
    assert_eq!(rule_names(&access), ["ownerDeletes"]);
}
