//! `permissions`: who may act on a document type's documents, from protocol
//! version 16 onward.
//!
//! A document type declaring the keyword names rules, each granting document
//! actions to subjects: `$contractOwner`, `$owner`, `$creator`,
//! `$authenticated`, or `@<role>`, a shared role the contract declares in
//! `config.roles`. A rule granting a create or a replace names the top-level
//! fields it covers, and any rule may carry a `when`, a condition in the
//! grammar of `propertyConstraints` that may also read `$actorId`, the identity
//! signing the transition. An action no rule grants is refused with
//! `DocumentActionNotPermittedError` (state code 40156). What this module adds
//! is *discovery*: which rules a document type declares. Deciding an action
//! needs the roles' membership documents and the totals a `when` reads, which
//! only the platform reads, so no pre-check is offered.

use crate::data_contract::document_type_property_constraints::rule_to_js;
use crate::error::{WasmDppError, WasmDppResult};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::permissions::{
    ALL_FIELDS, DocumentPermissions, DocumentTypePermissionsGetters, PERMISSIONS, PermissionFields,
    PermissionRule, RULE_WHEN,
};
use js_sys::{Array, Object, Reflect};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const DOCUMENT_PERMISSIONS_TS: &'static str = r#"
/**
 * Who a permission rule is for: the contract's owner, the document's owner,
 * its creator, any identity signing the transition, or `@` and the name of a
 * shared role the contract declares in `config.roles`. On a create `$owner`
 * and `$creator` are the writer.
 */
export type DocumentPermissionSubject =
  | '$contractOwner'
  | '$owner'
  | '$creator'
  | '$authenticated'
  | `@${string}`;

/**
 * A document action a permission rule grants, spelled as the `tokenCost` and
 * `actionFees` keys spell it, and `erase`.
 */
export type DocumentPermissionAction =
  | 'create'
  | 'replace'
  | 'delete'
  | 'erase'
  | 'transfer'
  | 'update_price'
  | 'purchase';

/**
 * One named rule of a document type's `permissions`.
 */
export type DocumentPermissionRule = {
  /** The rule's name, its key in `permissions`. Rules are listed in name order. */
  name: string;
  /** The subjects the rule is for, as listed: any one of them qualifies. */
  roles: DocumentPermissionSubject[];
  /** The actions the rule grants, in the order of `DocumentPermissionAction`. */
  actions: DocumentPermissionAction[];
  /**
   * The top-level properties a create the rule grants may set, or a replace
   * may change: `['*']` for every one but those the type's moderators change
   * (`moderatorAbilities.changeFields`), or their names in name order. Present
   * exactly when the rule grants `create` or `replace`.
   */
  fields?: string[];
  /**
   * The condition under which the rule grants, as the schema declares it.
   * Absent when the rule always grants.
   */
  when?: PropertyConstraintCondition;
};

/**
 * A document type's `permissions`: its rules, in name order, and the shared
 * roles of `config.roles` they name, in name order.
 */
export type DocumentPermissions = {
  rules: DocumentPermissionRule[];
  roles: string[];
};
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DocumentPermissions | undefined")]
    pub type DocumentPermissionsJs;

    #[wasm_bindgen(typescript_type = "Map<string, DocumentPermissions>")]
    pub type DocumentPermissionsMapJs;
}

/// `Reflect::set`, naming the rule in the error.
fn set_field(target: &Object, key: &str, value: &JsValue, rule: &str) -> WasmDppResult<()> {
    Reflect::set(target, &JsValue::from_str(key), value).map_err(|_| {
        WasmDppError::generic(format!(
            "unable to serialize the `{key}` field of the permissions rule '{rule}'"
        ))
    })?;
    Ok(())
}

/// The `permissions` of `document_type` as JS, `None` for a type that declares
/// none, whose access follows its shortcut keywords (`creationRestrictionMode`,
/// `ownerRefersTo`, `creatorRefersTo` and the owner's implicit rights).
///
/// The parsed rules give the subjects, the actions and the fields; a rule's
/// `when` is the schema's declaration, which is what an app wrote, with
/// integer literals past `Number.MAX_SAFE_INTEGER` as `bigint`.
pub(crate) fn permissions_for_document_type(
    document_type: DocumentTypeRef<'_>,
) -> WasmDppResult<Option<Object>> {
    let Some(permissions) = document_type.permissions() else {
        return Ok(None);
    };
    let declarations = document_type
        .schema()
        .get_optional_value(PERMISSIONS)
        .ok()
        .flatten();
    Ok(Some(permissions_to_js(permissions, declarations)?))
}

fn permissions_to_js(
    permissions: &DocumentPermissions,
    declarations: Option<&dpp::platform_value::Value>,
) -> WasmDppResult<Object> {
    let rules = Array::new();
    for (name, rule) in &permissions.rules {
        let declared_when = match rule.when {
            None => None,
            Some(_) => Some(
                declarations
                    .and_then(|declarations| declarations.get_optional_value(name).ok().flatten())
                    .and_then(|declared| declared.get_optional_value(RULE_WHEN).ok().flatten())
                    .ok_or_else(|| {
                        WasmDppError::generic(format!(
                            "the condition of the permissions rule '{name}' is missing from the \
                             document type's schema"
                        ))
                    })?,
            ),
        };
        rules.push(&permission_rule_to_js(name, rule, declared_when)?);
    }

    let roles = Array::new();
    for role in permissions.roles.keys() {
        roles.push(&JsValue::from_str(role));
    }

    let object = Object::new();
    Reflect::set(&object, &JsValue::from_str("rules"), &rules)
        .map_err(|_| WasmDppError::generic("unable to serialize the permissions rules"))?;
    Reflect::set(&object, &JsValue::from_str("roles"), &roles)
        .map_err(|_| WasmDppError::generic("unable to serialize the permissions roles"))?;
    Ok(object)
}

/// The rule `name` as a `DocumentPermissionRule`: its subjects, actions and fields as parsed,
/// and `when` as written (`declared_when`), with integer literals past
/// `Number.MAX_SAFE_INTEGER` as `bigint`.
pub(crate) fn permission_rule_to_js(
    name: &str,
    rule: &PermissionRule,
    declared_when: Option<&dpp::platform_value::Value>,
) -> WasmDppResult<JsValue> {
    let object = Object::new();
    set_field(&object, "name", &JsValue::from_str(name), name)?;

    let subjects = Array::new();
    for subject in &rule.subjects {
        subjects.push(&JsValue::from_str(&subject.to_string()));
    }
    set_field(&object, "roles", &subjects, name)?;

    let actions = Array::new();
    for action in &rule.actions {
        actions.push(&JsValue::from_str(action.wire_name()));
    }
    set_field(&object, "actions", &actions, name)?;

    if let Some(fields) = &rule.fields {
        let listed = Array::new();
        match fields {
            PermissionFields::All => {
                listed.push(&JsValue::from_str(ALL_FIELDS));
            }
            PermissionFields::Named(named) => {
                for field in named {
                    listed.push(&JsValue::from_str(field));
                }
            }
        }
        set_field(&object, "fields", &listed, name)?;
    }

    if let Some(declared) = declared_when {
        set_field(
            &object,
            "when",
            &rule_to_js(declared, "permissions", name)?,
            name,
        )?;
    }
    Ok(object.into())
}
