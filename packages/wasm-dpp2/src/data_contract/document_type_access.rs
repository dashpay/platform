//! `documentTypeAccess`: who may do what on any document type, read-only.
//!
//! Marshals dpp's `DocumentTypeAccess` one to one: the rules (declared, or for a type without
//! `permissions` the ones its shortcut keywords mean), the roles they name, the shortcut
//! keywords no rule says, the data keywords that read the writer, and the type's moderator
//! abilities. dpp derives all of it; nothing is decided here.

use crate::data_contract::document_type_permissions::permission_rule_to_js;
use crate::error::{WasmDppError, WasmDppResult};
use crate::serialization;
use dpp::data_contract::document_type::access::{
    AccessRole, DocumentTypeAccess, KeywordWithoutRules, ModeratorAbilities, WriterRead,
};
use js_sys::{Array, Object, Reflect};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_TYPE_ACCESS_TS: &'static str = r#"
/**
 * The keywords that judge an identity of the document, the writer
 * (`ownerRefersTo`) or the creator (`creatorRefersTo`), which a type without
 * `permissions` may hold in membership form.
 */
export type DocumentWriterReferenceKeyword = 'ownerRefersTo' | 'creatorRefersTo';

/**
 * A role the rules of a `DocumentTypeAccess` name.
 */
export type DocumentAccessRole = {
  /** The role's name: `@<name>` in the rules. */
  name: string;
  /**
   * The role as `config.roles` declares it, or, for a role standing for a
   * shortcut keyword, would declare it: the keyword's declaration without
   * `type`, the writer named `'$actorId'`.
   */
  declaration: ContractRole;
  /** The shortcut keyword the role stands for; absent for a role of `config.roles`. */
  standsFor?: DocumentWriterReferenceKeyword;
};

/**
 * A shortcut keyword no rule says, which keeps deciding beside the rules shown:
 * a role would read a property of the document that can change, the role
 * grammar or its registration checks refuse it, or an expression mixes
 * membership and commitment leaves.
 */
export type DocumentAccessKeywordWithoutRules = {
  keyword: DocumentWriterReferenceKeyword;
  /** Why no rule says what it says. */
  reason: string;
};

/**
 * A data keyword that reads the writer:
 * - `ownerRefersTo`, `creatorRefersTo`: in commitment form, finding a commitment of the writer's own;
 * - `refersTo`: a property reference reading `$ownerId` or `$actorId`;
 * - `consume`: a property reference consuming the writer's own document;
 * - `identityProperty`: a key id naming a key of `$ownerId` or `$creatorId`;
 * - `distinctFrom`: a property that must differ from `$ownerId`;
 * - `encryptedFor.recipient`: a property encrypted to `$ownerId`;
 * - `propertyConstraints`: a rule comparing `$ownerId` or `$actorId`, or a total depending on the owner.
 */
export type DocumentWriterReadKeyword =
  | 'ownerRefersTo'
  | 'creatorRefersTo'
  | 'refersTo'
  | 'consume'
  | 'identityProperty'
  | 'distinctFrom'
  | 'encryptedFor.recipient'
  | 'propertyConstraints';

/**
 * A data keyword of a document type that reads the writer, who on a create is
 * the document's owner and the identity signing. It binds every write it
 * judges, whoever the rules let write: it can narrow creation, never widen it.
 */
export type DocumentWriterRead = {
  keyword: DocumentWriterReadKeyword;
  /**
   * The dotted path of the property, `'$ownerId'` or `'$creatorId'` for a
   * writer or creator reference, or the name of a `propertyConstraints` rule.
   */
  path: string;
};

/**
 * What the contract's moderators may do to the type's documents
 * (`moderatorAbilities`), each key's default applied. Moderation is its own
 * procedure beside the rules.
 */
export type DocumentModeratorAbilities = {
  delete: boolean;
  /** Seconds after a document's last change the moderators may delete it; absent for no limit. */
  deleteWithin?: number;
  deleteKeepsRecord: boolean;
  deleteRefundsOwner: boolean;
  deleteSettled?: {
    leader: boolean;
    approvals: number;
    approversPredateDocument: boolean;
  };
  deleteKeepsFields: string[];
  changeFields: string[];
};

/**
 * Who may do what on a document type. `source` says where the rules come
 * from: `'permissions'` for a type that declares them, `'shortcuts'` for one
 * that does not, whose rules are what its shortcut keywords and the owner's
 * implicit rights mean. Discovery only: whether an identity holds a role, and
 * whether a `when` reading a total holds, is read from state, so only the
 * platform decides an action.
 */
export type DocumentTypeAccess = {
  source: 'permissions' | 'shortcuts';
  /** The rules, in name order. */
  rules: DocumentPermissionRule[];
  /** The roles the rules name, in name order. */
  roles: DocumentAccessRole[];
  /** The shortcut keywords no rule says; empty on a type with permissions. */
  withoutRuleEquivalent: DocumentAccessKeywordWithoutRules[];
  /** The data keywords that read the writer. */
  writerReads: DocumentWriterRead[];
  moderatorAbilities: DocumentModeratorAbilities;
};
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentTypeAccess")]
    pub type DocumentTypeAccessJs;
}

/// `Reflect::set`, naming the field in the error.
fn set_field(target: &Object, key: &str, value: &JsValue) -> WasmDppResult<()> {
    Reflect::set(target, &JsValue::from_str(key), value).map_err(|_| {
        WasmDppError::generic(format!(
            "unable to serialize the `{key}` field of the document type access"
        ))
    })?;
    Ok(())
}

fn strings<'a>(values: impl IntoIterator<Item = &'a String>) -> Array {
    let array = Array::new();
    for value in values {
        array.push(&JsValue::from_str(value));
    }
    array
}

fn role_to_js(name: &str, role: &AccessRole) -> WasmDppResult<JsValue> {
    let object = Object::new();
    set_field(&object, "name", &JsValue::from_str(name))?;
    let declaration = dpp::platform_value::to_value(&role.declaration)
        .map_err(|error| WasmDppError::serialization(format!("role '{name}': {error}")))?;
    // A role names the properties of its membership type as keys, which may be any property name
    set_field(
        &object,
        "declaration",
        &serialization::platform_value_to_object_with_own_keys(&declaration)?,
    )?;
    if let Some(keyword) = role.stands_for {
        set_field(
            &object,
            "standsFor",
            &JsValue::from_str(keyword.wire_name()),
        )?;
    }
    Ok(object.into())
}

fn without_rules_to_js(without: &KeywordWithoutRules) -> WasmDppResult<JsValue> {
    let object = Object::new();
    set_field(
        &object,
        "keyword",
        &JsValue::from_str(without.keyword.wire_name()),
    )?;
    set_field(&object, "reason", &JsValue::from_str(&without.reason))?;
    Ok(object.into())
}

fn writer_read_to_js(read: &WriterRead) -> WasmDppResult<JsValue> {
    let object = Object::new();
    set_field(
        &object,
        "keyword",
        &JsValue::from_str(read.keyword.wire_name()),
    )?;
    set_field(&object, "path", &JsValue::from_str(&read.path))?;
    Ok(object.into())
}

fn moderator_abilities_to_js(abilities: &ModeratorAbilities) -> WasmDppResult<JsValue> {
    let object = Object::new();
    set_field(&object, "delete", &JsValue::from_bool(abilities.delete))?;
    if let Some(seconds) = abilities.delete_within_seconds {
        set_field(&object, "deleteWithin", &JsValue::from(seconds))?;
    }
    set_field(
        &object,
        "deleteKeepsRecord",
        &JsValue::from_bool(abilities.delete_keeps_record),
    )?;
    set_field(
        &object,
        "deleteRefundsOwner",
        &JsValue::from_bool(abilities.delete_refunds_owner),
    )?;
    if let Some(settled) = abilities.delete_settled {
        let rule = Object::new();
        set_field(&rule, "leader", &JsValue::from_bool(settled.leader))?;
        set_field(&rule, "approvals", &JsValue::from(settled.approvals))?;
        set_field(
            &rule,
            "approversPredateDocument",
            &JsValue::from_bool(settled.approvers_predate_document),
        )?;
        set_field(&object, "deleteSettled", &rule)?;
    }
    set_field(
        &object,
        "deleteKeepsFields",
        &strings(&abilities.delete_keeps_fields),
    )?;
    set_field(&object, "changeFields", &strings(&abilities.change_fields))?;
    Ok(object.into())
}

/// `access` as a `DocumentTypeAccess`.
pub(crate) fn access_to_js(access: &DocumentTypeAccess) -> WasmDppResult<Object> {
    let object = Object::new();
    set_field(
        &object,
        "source",
        &JsValue::from_str(access.source.wire_name()),
    )?;

    let rules = Array::new();
    for (name, rule) in &access.rules {
        rules.push(&permission_rule_to_js(
            name,
            &rule.rule,
            rule.when.as_ref(),
        )?);
    }
    set_field(&object, "rules", &rules)?;

    let roles = Array::new();
    for (name, role) in &access.roles {
        roles.push(&role_to_js(name, role)?);
    }
    set_field(&object, "roles", &roles)?;

    let without = Array::new();
    for keyword in &access.without_rule_equivalent {
        without.push(&without_rules_to_js(keyword)?);
    }
    set_field(&object, "withoutRuleEquivalent", &without)?;

    let reads = Array::new();
    for read in &access.writer_reads {
        reads.push(&writer_read_to_js(read)?);
    }
    set_field(&object, "writerReads", &reads)?;

    set_field(
        &object,
        "moderatorAbilities",
        &moderator_abilities_to_js(&access.moderator_abilities)?,
    )?;
    Ok(object)
}
