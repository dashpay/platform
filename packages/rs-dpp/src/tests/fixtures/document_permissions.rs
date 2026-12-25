//! The worked examples of document permissions, as contracts in their JSON form: a forum, public
//! grants, a collectible marketplace, team tasks, a wiki, a club, a forge and a DPNS-like
//! registry ([`worked_examples`]). All but the registry are the contracts of the book's
//! permissions chapters. Each declares its shared roles in a config V3, so it registers only
//! where the document permission tables are selected. The contract's id and owner are
//! placeholders a transition constructor replaces.

use platform_value::string_encoding::Encoding;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value};

/// The tables of `platform_version` with the generation that precedes document permissions in
/// every slot that parses, checks, freezes or stores them, and every other slot as it is: the
/// parser, the definition build, the native check, the reference parse, the rule parse, the schema diff, the
/// config range, the compiled form, both update validations and the contract reference
/// validation. A test comparing a permission generation with its predecessor on what both
/// read runs the two tables side by side.
pub fn without_document_permissions(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut tables = platform_version.clone();
    let contract_versions = &mut tables.dpp.contract_versions;
    contract_versions.config.max_version = 2;
    contract_versions.config.default_current_version = 2;
    contract_versions.contract_storage_document_type_version = 0;
    let class_methods = &mut contract_versions
        .document_type_versions
        .class_method_versions;
    class_methods.try_from_schema = 4;
    class_methods.try_from_definition = Some(0);
    let schema = &mut contract_versions.document_type_versions.schema;
    schema.check_document_type_schema = 1;
    schema.apply_property_reference = Some(1);
    schema.parse_property_constraints = Some(1);
    schema.parse_permission_condition = None;
    schema.validate_permissions = None;
    schema.compile_role = None;
    schema.validate_schema_compatibility = 2;
    tables.dpp.validation.document_type.validate_update = 3;
    tables.dpp.validation.data_contract.validate_config_update = 2;
    tables
        .drive_abci
        .validation_and_processing
        .state_transitions
        .data_contract_reference_validation = 0;
    tables
}

/// The base58 text of the identifier of 32 bytes `byte`.
pub fn base58(byte: u8) -> String {
    Identifier::from([byte; 32]).to_string(Encoding::Base58)
}

/// A role as a config declares it: `declaration`, in the role grammar, with the role's
/// `$formatVersion` beside its keys. A role's operands carry none.
pub fn versioned_role(mut declaration: Value) -> Value {
    if let Value::Object(entries) = &mut declaration {
        entries.insert("$formatVersion".to_string(), json!("0"));
    }
    declaration
}

/// The role `role`, as a config declares it, written as an operand of another role: without
/// its `$formatVersion`.
pub fn as_operand(mut role: Value) -> Value {
    if let Value::Object(entries) = &mut role {
        entries.remove("$formatVersion");
    }
    role
}

/// A contract of `document_schemas` whose config V3 declares `roles` (and, when it is not
/// null, `moderation`).
pub fn contract_json(roles: Value, moderation: Value, document_schemas: Value) -> Value {
    let mut config = json!({ "$formatVersion": "3", "roles": roles });
    if !moderation.is_null() {
        config["moderation"] = moderation;
    }
    json!({
        "$formatVersion": "1",
        "id": base58(7),
        "ownerId": base58(8),
        "version": 1,
        "config": config,
        "documentSchemas": document_schemas,
    })
}

/// A contract-owner-only membership type keyed by a unique `identityId`.
pub fn membership_type(extra_properties: Value, permissions: Value) -> Value {
    let mut properties = json!({ "identityId": { "type": "identifier", "position": 0 } });
    if let (Some(properties), Value::Object(extra)) = (properties.as_object_mut(), extra_properties)
    {
        properties.extend(extra);
    }
    json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": properties,
        "required": ["identityId"],
        "additionalProperties": false,
        "permissions": permissions,
    })
}

/// `value`, a reference declaration, with every value naming the writer `"$ownerId"` written
/// `"$actorId"`: on a type with permissions `$ownerId` is the document's owner. Keys stay, so a
/// found document's own `$ownerId` is still read as one.
pub fn with_actor_as_writer(value: &mut Value) {
    match value {
        Value::String(text) if text == "$ownerId" => *text = "$actorId".to_string(),
        Value::Array(items) => items.iter_mut().for_each(with_actor_as_writer),
        Value::Object(entries) => entries.values_mut().for_each(with_actor_as_writer),
        _ => {}
    }
}

/// A role leaf finding the member of `document_type` whose `identityId` is the acting identity.
pub fn find_by_identity(document_type: &str) -> Value {
    json!({ "documentType": document_type, "findBy": { "identityId": "$actorId" } })
}

/// The community forum: closed member and tag editor roles, a moderated post type, and a
/// report type whose moderators change two fields.
pub fn forum() -> Value {
    contract_json(
        json!({
            "member": versioned_role(find_by_identity("members")),
            "tagEditor": {
                "$formatVersion": "0",
                "documentType": "members",
                "findBy": { "identityId": "$actorId" },
                "where": { "tagEditor": { "const": true } }
            }
        }),
        json!({ "moderators": { "$type": "contractOwner" }, "banlist": true }),
        json!({
            "members": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
                "immutable": ["identityId"],
                "properties": {
                    "identityId": { "type": "identifier", "position": 0 },
                    "displayName": { "type": "string", "maxLength": 64, "position": 1 },
                    "tagEditor": { "type": "boolean", "position": 2 }
                },
                "required": ["identityId", "displayName"],
                "additionalProperties": false,
                "permissions": {
                    "ownerEnrols":  { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                    "ownerEdits":   { "roles": "$contractOwner", "actions": ["replace"], "fields": ["displayName", "tagEditor"] },
                    "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
                }
            },
            "posts": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "moderatorAbilities": { "delete": true },
                "properties": {
                    "threadId": { "type": "identifier", "position": 0 },
                    "body": { "type": "string", "maxLength": 10000, "position": 1 },
                    "tags": { "type": "array", "items": { "type": "string", "maxLength": 32 }, "maxItems": 8, "position": 2 }
                },
                "required": ["threadId", "body"],
                "additionalProperties": false,
                "permissions": {
                    "membersPost":    { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "authorEdits":    { "roles": "$owner", "actions": ["replace"], "fields": ["body", "tags"] },
                    "authorDeletes":  { "roles": "$owner", "actions": ["delete"] },
                    "editorsFixTags": { "roles": "@tagEditor", "actions": ["replace"], "fields": ["tags"] }
                }
            },
            "report": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "moderatorAbilities": { "changeFields": ["status", "resolution"] },
                "indices": [{ "name": "byStatus", "properties": [{ "status": "asc" }, { "$createdAt": "asc" }] }],
                "properties": {
                    "postId": { "type": "identifier", "refersTo": { "type": "deletableDocument", "documentType": "posts" }, "position": 0 },
                    "reason": { "type": "u8", "minimum": 0, "maximum": 8, "position": 1 },
                    "status": { "type": "u8", "minimum": 1, "maximum": 3, "position": 2 },
                    "resolution": { "type": "string", "maxLength": 200, "position": 3 }
                },
                "required": ["$createdAt", "postId", "reason"],
                "additionalProperties": false,
                "permissions": {
                    "membersReport":     { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "reporterWithdraws": { "roles": "$owner", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// Public grants: a closed board, and awards any board member corrects or removes.
pub fn grants() -> Value {
    contract_json(
        json!({ "board": versioned_role(find_by_identity("boardMember")) }),
        Value::Null,
        json!({
            "boardMember": membership_type(json!({}), json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "award": {
                "type": "object",
                "documentsMutable": true,
                "documentsKeepHistory": true,
                "canBeDeleted": true,
                "canBeErased": true,
                "immutable": [
                    { "property": "amountCredits", "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } },
                    { "property": "decision",      "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } }
                ],
                "properties": {
                    "projectTitle": { "type": "string", "maxLength": 160, "position": 0 },
                    "amountCredits": { "type": "u32", "minimum": 1, "maximum": 1000000000, "position": 1 },
                    "decision": { "type": "string", "enum": ["awarded", "withdrawn"], "position": 2 },
                    "publicReason": { "type": "string", "maxLength": 2000, "position": 3 }
                },
                "required": ["projectTitle", "amountCredits", "decision", "publicReason"],
                "additionalProperties": false,
                "permissions": {
                    "boardPublishes": {
                        "roles": "@board",
                        "actions": ["create"],
                        "fields": ["*"],
                        "when": { "equal": ["decision", { "const": "awarded" }] }
                    },
                    "boardCorrects": { "roles": "@board", "actions": ["replace"], "fields": ["amountCredits", "decision", "publicReason"] },
                    "boardRemoves":  { "roles": "@board", "actions": ["delete"] },
                    "contractOwnerErases": { "roles": "$contractOwner", "actions": ["erase"] }
                }
            }
        }),
    )
}

/// The collectible marketplace: curators appointed by the contract owner clear items, anyone
/// lists and buys them, their owner transfers and reprices them, and a `propertyConstraints`
/// rule lets an item change hands only once cleared, guarded by `$old.$revision` so it holds no
/// create to it.
pub fn marketplace() -> Value {
    contract_json(
        json!({ "curator": versioned_role(find_by_identity("curators")) }),
        Value::Null,
        json!({
            "curators": membership_type(json!({}), json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "item": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": false,
                "transferable": 1,
                "tradeMode": 1,
                "properties": {
                    "title": { "type": "string", "maxLength": 120, "position": 0 },
                    "curation": { "type": "string", "enum": ["unreviewed", "cleared", "rejected"], "maxLength": 10, "position": 1 }
                },
                "required": ["title", "curation"],
                "additionalProperties": false,
                "propertyConstraints": {
                    "changesHandsOnlyWhenCleared": {
                        "ifThen": [
                            { "allOf": [ { "greaterThan": ["$old.$revision", 0] }, { "notEqual": ["$ownerId", "$old.$ownerId"] } ] },
                            { "equal": ["curation", { "const": "cleared" }] }
                        ]
                    }
                },
                "permissions": {
                    "anyoneLists": {
                        "roles": "$authenticated",
                        "actions": ["create"],
                        "fields": ["*"],
                        "when": { "equal": ["curation", { "const": "unreviewed" }] }
                    },
                    "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] },
                    "curatorsReview":  { "roles": "@curator", "actions": ["replace"], "fields": ["curation"] },
                    "ownerTransfers":  { "roles": "$owner", "actions": ["transfer"] },
                    "ownerReprices": {
                        "roles": "$owner",
                        "actions": ["update_price"],
                        "when": { "equal": ["$old.curation", { "const": "cleared" }] }
                    },
                    "anyoneBuys": { "roles": "$authenticated", "actions": ["purchase"] }
                }
            }
        }),
    )
}

/// Team tasks: a role scoped by the task's frozen `teamId`, and `$actorId` naming the assignee.
pub fn tasks() -> Value {
    contract_json(
        json!({
            "teamMember": {
                "$formatVersion": "0",
                "documentType": "membership",
                "findBy": { "teamId": "teamId", "memberId": "$actorId" }
            }
        }),
        Value::Null,
        json!({
            "membership": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byTeamMember", "properties": [{ "teamId": "asc" }, { "memberId": "asc" }], "unique": true }],
                "properties": {
                    "teamId": { "type": "identifier", "position": 0 },
                    "memberId": { "type": "identifier", "position": 1 }
                },
                "required": ["teamId", "memberId"],
                "additionalProperties": false,
                "permissions": {
                    "ownerAdds":    { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                    "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
                }
            },
            "task": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "immutable": ["teamId"],
                "properties": {
                    "teamId":   { "type": "identifier", "position": 0 },
                    "title":    { "type": "string", "maxLength": 200, "position": 1 },
                    "assignee": { "type": "identifier", "position": 2 },
                    "state":    { "type": "string", "enum": ["open", "done"], "position": 3 }
                },
                "required": ["teamId", "title", "assignee", "state"],
                "additionalProperties": false,
                "permissions": {
                    "teamCreates":    { "roles": "@teamMember", "actions": ["create"], "fields": ["*"] },
                    "ownerEdits":     { "roles": "$owner", "actions": ["replace"], "fields": ["title", "assignee", "state"] },
                    "teamReassigns":  { "roles": "@teamMember", "actions": ["replace"], "fields": ["assignee"] },
                    "assigneeCloses": {
                        "roles": "$authenticated",
                        "actions": ["replace"],
                        "fields": ["state"],
                        "when": { "allOf": [
                            { "equal": ["$actorId", "$old.assignee"] },
                            { "equal": ["state", { "const": "done" }] }
                        ] }
                    },
                    "ownerDeletes":   { "roles": "$owner", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// The wiki: anyone drafts a page, its author keeps it, and editors appointed by the contract
/// owner fix the text of published pages; `immutable` conditions freeze a locked page.
pub fn wiki() -> Value {
    contract_json(
        json!({ "editor": versioned_role(find_by_identity("editor")) }),
        Value::Null,
        json!({
            "editor": membership_type(json!({}), json!({
                "ownerAppoints":  { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerDismisses": { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "page": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "title": { "type": "string", "maxLength": 120, "position": 0 },
                    "text": { "type": "string", "maxLength": 20000, "position": 1 },
                    "status": { "type": "string", "enum": ["draft", "published", "locked"], "maxLength": 9, "position": 2 }
                },
                "required": ["title", "text", "status"],
                "additionalProperties": false,
                "immutable": [
                    { "property": "title",  "when": { "equal": ["$old.status", { "const": "locked" }] } },
                    { "property": "text",   "when": { "equal": ["$old.status", { "const": "locked" }] } },
                    { "property": "status", "when": { "equal": ["$old.status", { "const": "locked" }] } }
                ],
                "permissions": {
                    "anyoneDrafts": {
                        "roles": "$authenticated",
                        "actions": ["create"],
                        "fields": ["*"],
                        "when": { "equal": ["status", { "const": "draft" }] }
                    },
                    "authorEdits":   { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                    "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
                    "editorsFixText": {
                        "roles": "@editor",
                        "actions": ["replace"],
                        "fields": ["text"],
                        "when": { "equal": ["$old.status", { "const": "published" }] }
                    }
                }
            }
        }),
    )
}

/// The club: admins appointed by the contract owner enrol members, members post events, and
/// admins cancel any member's event.
pub fn club() -> Value {
    contract_json(
        json!({
            "admin": versioned_role(find_by_identity("admin")),
            "member": versioned_role(find_by_identity("member"))
        }),
        Value::Null,
        json!({
            "admin": membership_type(json!({}), json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "member": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
                "immutable": ["identityId"],
                "properties": {
                    "identityId": { "type": "identifier", "position": 0 },
                    "nickname": { "type": "string", "maxLength": 32, "position": 1 }
                },
                "required": ["identityId"],
                "additionalProperties": false,
                "permissions": {
                    "adminsEnrol":  { "roles": "@admin", "actions": ["create"], "fields": ["*"] },
                    "adminsRename": { "roles": "@admin", "actions": ["replace"], "fields": ["nickname"] },
                    "adminsRemove": { "roles": "@admin", "actions": ["delete"] }
                }
            },
            "event": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "title": { "type": "string", "maxLength": 120, "position": 0 },
                    "startsAt": { "type": "u64", "minimum": 0, "position": 1 }
                },
                "required": ["title", "startsAt"],
                "additionalProperties": false,
                "permissions": {
                    "membersPost":      { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "organiserEdits":   { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                    "organiserCancels": { "roles": "$owner", "actions": ["delete"] },
                    "adminsCancel":     { "roles": "@admin", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// The forge: anyone creates a repository, its owner appoints maintainers, and the owner and
/// the maintainers of a repository triage every issue naming it, never another's. Both roles
/// are closed relative to the issue's `repositoryId`: `repoOwner` finds the repository by id
/// and names the actor as its owner, and `maintainer` binds the repository a maintainer document
/// names, whose owner alone creates it.
pub fn forge() -> Value {
    contract_json(
        json!({
            "repoOwner": {
                "$formatVersion": "0",
                "documentType": "repository",
                "findBy": { "$id": "repositoryId" },
                "where": { "$ownerId": "$actorId" }
            },
            "maintainer": {
                "$formatVersion": "0",
                "documentType": "maintainer",
                "findBy": { "repositoryId": "repositoryId", "identityId": "$actorId" }
            }
        }),
        Value::Null,
        json!({
            "repository": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": false,
                "properties": {
                    "name": { "type": "string", "maxLength": 100, "position": 0 },
                    "description": { "type": "string", "maxLength": 500, "position": 1 }
                },
                "required": ["name"],
                "additionalProperties": false,
                "permissions": {
                    "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                    "ownerEdits":    { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
                }
            },
            "maintainer": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byRepoAndIdentity", "properties": [{ "repositoryId": "asc" }, { "identityId": "asc" }], "unique": true }],
                "properties": {
                    "repositoryId": { "type": "identifier", "position": 0 },
                    "identityId":   { "type": "identifier", "position": 1 }
                },
                "required": ["repositoryId", "identityId"],
                "additionalProperties": false,
                "permissions": {
                    "repoOwnerAppoints": { "roles": "@repoOwner", "actions": ["create"], "fields": ["*"] },
                    "repoOwnerRemoves":  { "roles": "@repoOwner", "actions": ["delete"] }
                }
            },
            "issue": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "immutable": ["repositoryId"],
                "properties": {
                    "repositoryId": { "type": "identifier", "position": 0 },
                    "title": { "type": "string", "maxLength": 200, "position": 1 },
                    "body":  { "type": "string", "maxLength": 20000, "position": 2 },
                    "labels": { "type": "array", "items": { "type": "string", "maxLength": 32 }, "maxItems": 10, "position": 3 },
                    "state": { "type": "string", "enum": ["open", "closed"], "maxLength": 6, "position": 4 }
                },
                "required": ["repositoryId", "title", "state"],
                "additionalProperties": false,
                "permissions": {
                    "anyoneOpens":   { "roles": "$authenticated", "actions": ["create"], "fields": ["*"],
                                       "when": { "equal": ["state", { "const": "open" }] } },
                    "authorEdits":   { "roles": "$owner", "actions": ["replace"], "fields": ["title", "body"] },
                    "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
                    "staffTriage":   { "roles": ["@repoOwner", "@maintainer"], "actions": ["replace"], "fields": ["labels", "state"] },
                    "staffRemoves":  { "roles": ["@repoOwner", "@maintainer"], "actions": ["delete"] }
                }
            }
        }),
    )
}

/// DPNS v3, its preorder and domain types given permissions, with a registrar that may take a
/// name down: the domain's `creatorRefersTo` is a commitment, the preorder is consumed by the
/// domain and the domain by the tombstone.
pub fn dpns_like() -> Value {
    let mut documents: Value = serde_json::from_str(include_str!(
        "../../../../dpns-contract/schema/v3/dpns-contract-documents.json"
    ))
    .expect("the DPNS v3 documents are JSON");
    documents["preorder"]["permissions"] = json!({
        "anyoneCommits": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
        "ownerDeletes":  { "roles": "$owner", "actions": ["delete"] }
    });
    // The DPNS commitment names the writer `$ownerId`, which on a type with permissions is the
    // document's owner: the writer is `$actorId` there
    for schema in ["preorder", "domain"] {
        let document = &mut documents[schema];
        for keyword in ["ownerRefersTo", "creatorRefersTo"] {
            if let Some(reference) = document.get_mut(keyword) {
                with_actor_as_writer(reference);
            }
        }
        if let Some(Value::Object(properties)) = document.get_mut("properties") {
            for property in properties.values_mut() {
                if let Some(reference) = property.get_mut("refersTo") {
                    with_actor_as_writer(reference);
                }
            }
        }
    }
    documents["domain"]["permissions"] = json!({
        "anyoneRegisters":  { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
        "ownerDeletes":     { "roles": "$owner", "actions": ["delete"] },
        "ownerTransfers":   { "roles": "$owner", "actions": ["transfer"] },
        "ownerPrices":      { "roles": "$owner", "actions": ["update_price"] },
        "anyoneBuys":       { "roles": "$authenticated", "actions": ["purchase"] },
        "registrarRemoves": { "roles": "@registrar", "actions": ["delete"] }
    });
    documents["registrar"] = json!({
        "type": "object",
        "creationRestrictionMode": 1,
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": { "identityId": { "type": "identifier", "position": 0 } },
        "required": ["identityId"],
        "additionalProperties": false
    });
    contract_json(
        json!({ "registrar": versioned_role(find_by_identity("registrar")) }),
        Value::Null,
        documents,
    )
}

/// Every worked example, by name.
pub fn worked_examples() -> [(&'static str, Value); 8] {
    [
        ("forum", forum()),
        ("grants", grants()),
        ("marketplace", marketplace()),
        ("tasks", tasks()),
        ("wiki", wiki()),
        ("club", club()),
        ("forge", forge()),
        ("dpns", dpns_like()),
    ]
}

/// A contract whose role classification takes exactly the 2,000,000 steps protocol version 16
/// allows (`max_role_classification_steps`), within its other limits: the 16 roles a contract
/// declares, five of them of the 256 leaves a type may name, in about 99,000 of the 100,000
/// bytes a contract may take serialized.
pub fn role_classification_at_step_bound() -> Value {
    const ROLES: usize = 5;
    const LEAVES: usize = 256;
    // How many of the leaves, counted across the roles, read one more changing property than
    // the 3 every leaf reads, and how many read a fixed one. Both are chosen so classification
    // takes exactly `max_role_classification_steps`, and must be retuned if what a read costs
    // changes.
    const LEAVES_READING_ONE_MORE_CHANGING: usize = 1137;
    const LEAVES_READING_ONE_FIXED: usize = 118;
    let large_roles: Vec<Vec<LeafReads>> = (0..ROLES)
        .map(|role| {
            (0..LEAVES)
                .map(|leaf| {
                    let nth = role * LEAVES + leaf;
                    LeafReads {
                        changing: 3 + usize::from(nth < LEAVES_READING_ONE_MORE_CHANGING),
                        fixed: usize::from(nth < LEAVES_READING_ONE_FIXED),
                    }
                })
                .collect()
        })
        .collect();
    role_classification_contract(&large_roles)
}

/// What one leaf of a large role of [`role_classification_contract`] compares of the member
/// document it finds by `identityId`: `changing` properties a replace may change, and `fixed`
/// properties frozen once written. A `where` takes 1 to 10 entries.
#[derive(Clone, Copy)]
struct LeafReads {
    changing: usize,
    fixed: usize,
}

/// A contract whose role classification takes many steps: one large role per entry of
/// `large_roles`, with one leaf for each of its reads, and roles of one leaf up to the 16 a
/// contract declares.
///
/// Every large role finds its members in a `source` type, and is named by a type of its own.
/// Fifteen replace rules of `source`, each naming the contract owner, the document's owner and
/// creator and every small role, let a replace change the changing properties, so classifying a
/// large role judges, for every leaf and every such property it reads, every subject of every
/// one of those rules. A read of a changing property costs hundreds of steps, a read of a fixed
/// one a single step.
fn role_classification_contract(large_roles: &[Vec<LeafReads>]) -> Value {
    // Long role names, apart only at their end, within the contract's size
    let role_name = |index: usize| format!("{}{index:02}", "r".repeat(46));
    let changing = |index: usize| format!("p{index}");
    let fixed = |index: usize| format!("f{index}");

    let mut roles = serde_json::Map::new();
    let mut schemas = serde_json::Map::new();
    let mut editors = vec![json!("$contractOwner"), json!("$owner"), json!("$creator")];
    for index in large_roles.len()..16 {
        roles.insert(role_name(index), versioned_role(find_by_identity("member")));
        editors.push(json!(format!("@{}", role_name(index))));
    }

    let (mut most_changing, mut most_fixed) = (0, 0);
    for (role, leaves) in large_roles.iter().enumerate() {
        let mut operands: Vec<Value> = leaves
            .iter()
            .enumerate()
            .map(|(leaf, reads)| {
                most_changing = most_changing.max(reads.changing);
                most_fixed = most_fixed.max(reads.fixed);
                // The leaf's number keeps the operands of a list apart
                let conditions: serde_json::Map<String, Value> = (0..reads.changing)
                    .map(changing)
                    .chain((0..reads.fixed).map(fixed))
                    .map(|property| (property, json!({ "notEqual": { "const": leaf } })))
                    .collect();
                json!({
                    "documentType": "source",
                    "findBy": { "identityId": "$actorId" },
                    "where": conditions
                })
            })
            .collect();
        // Up to 4 × 4 × 4 × 4, the deepest and widest expression a role takes. A list holds at
        // least two operands, so where one would be left over the last two lists share five.
        for combinator in ["allOf", "anyOf", "allOf", "anyOf"] {
            if operands.len() == 1 {
                break;
            }
            let mut lists = Vec::new();
            let mut rest = operands.as_slice();
            while !rest.is_empty() {
                let taken = match rest.len() {
                    5 => 3,
                    length => length.min(4),
                };
                let (list, after) = rest.split_at(taken);
                lists.push(json!({ combinator: list }));
                rest = after;
            }
            operands = lists;
        }
        let expression = operands.pop().unwrap_or_default();
        roles.insert(role_name(role), versioned_role(expression));
        schemas.insert(
            format!("note{role}"),
            json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["text"],
                "additionalProperties": false,
                "permissions": {
                    "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                    "holdersRemove": { "roles": format!("@{}", role_name(role)), "actions": ["delete"] }
                }
            }),
        );
    }

    let mut properties = serde_json::Map::new();
    properties.insert(
        "identityId".to_string(),
        json!({ "type": "identifier", "position": 0 }),
    );
    let names = (0..most_changing)
        .map(changing)
        .chain((0..most_fixed).map(fixed));
    for (position, name) in names.enumerate() {
        properties.insert(name, json!({ "type": "u16", "position": position + 1 }));
    }
    let immutable: Vec<String> = std::iter::once("identityId".to_string())
        .chain((0..most_fixed).map(fixed))
        .collect();
    let mut rules = serde_json::Map::new();
    rules.insert(
        "ownerAdds".to_string(),
        json!({ "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }),
    );
    for index in 1..16 {
        rules.insert(
            format!("edits{index:02}"),
            json!({ "roles": editors, "actions": ["replace"], "fields": ["*"] }),
        );
    }
    schemas.insert(
        "member".to_string(),
        membership_type(
            json!({}),
            json!({
                "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
            }),
        ),
    );
    schemas.insert(
        "source".to_string(),
        json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": false,
            "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
            "immutable": immutable,
            "properties": properties,
            "required": ["identityId"],
            "additionalProperties": false,
            "permissions": rules
        }),
    );

    contract_json(Value::Object(roles), Value::Null, Value::Object(schemas))
}
