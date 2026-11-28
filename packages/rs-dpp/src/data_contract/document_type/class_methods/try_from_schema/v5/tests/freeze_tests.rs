//! Permissions and shared roles are frozen on contract update.

use super::*;

fn updated(mut contract: Value) -> Value {
    contract["version"] = json!(2);
    contract
}

fn update_errors(old: &Value, new: &Value) -> Vec<u32> {
    use crate::block::block_info::BlockInfo;
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
    let old = accepted(old);
    let new = accepted(new);
    old.validate_update(&new, &BlockInfo::default(), &TEST_PLATFORM_V5)
        .expect("the update is judged")
        .errors
        .iter()
        .map(ErrorWithCode::code)
        .collect()
}

#[test]
fn should_accept_an_update_keeping_the_rules_and_adding_a_type_with_permissions() {
    let old = club();
    assert!(update_errors(&old, &updated(old.clone())).is_empty());
    let mut new = updated(old.clone());
    new["documentSchemas"]["notice"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false,
        "permissions": {
            "adminsPost": { "roles": "@admin", "actions": ["create"], "fields": ["*"] },
            "adminsRemove": { "roles": "@admin", "actions": ["delete"] }
        }
    });
    assert_eq!(update_errors(&old, &new), Vec::<u32>::new());
}

/// Every change to the rules is reported at its own path, as an incompatible schema change.
#[test]
fn should_refuse_changing_the_rules_and_report_every_change() {
    let old = club();
    let mut new = updated(old.clone());
    new["documentSchemas"]["event"]["permissions"]["adminsCancel"]["roles"] =
        json!("$contractOwner");
    new["documentSchemas"]["event"]["permissions"]["organiserEdits"]["fields"] = json!(["title"]);
    let errors = update_errors(&old, &new);
    assert_eq!(errors, vec![10246, 10246], "{errors:?}");
    // Removing a rule, or the keyword, is a change too
    let mut new = updated(old.clone());
    new["documentSchemas"]["event"]["permissions"]
        .as_object_mut()
        .expect("permissions is an object")
        .remove("adminsCancel");
    assert_eq!(update_errors(&old, &new), vec![10246]);
}

/// A type cannot switch from the shortcuts to permissions by an update.
#[test]
fn should_refuse_adding_permissions_to_a_type_without_them() {
    let mut old = club();
    old["documentSchemas"]["notice"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false
    });
    let mut new = updated(old.clone());
    new["documentSchemas"]["notice"]["permissions"] = json!({
        "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
    });
    let errors = update_errors(&old, &new);
    assert!(errors.contains(&10246), "{errors:?}");
}

#[test]
fn should_refuse_changing_the_roles_or_lowering_the_config() {
    use crate::block::block_info::BlockInfo;
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::accessors::v0::DataContractV0Setters;
    use crate::data_contract::config::v2::DataContractConfigV2;
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
    let old = club();
    // A role added to a contract
    let mut new = updated(old.clone());
    new["config"]["roles"]["guest"] = find_by_identity("member");
    assert_eq!(update_errors(&old, &new), vec![40002]);
    // A role changed
    let mut new = updated(old.clone());
    new["config"]["roles"]["member"]["where"] = json!({ "nickname": { "const": "regular" } });
    let errors = update_errors(&old, &new);
    assert!(errors.contains(&40002), "{errors:?}");
    // The config sent as V2, which would drop the roles
    let stored = accepted(&old);
    let mut lowered = accepted(&updated(old.clone()));
    lowered.set_config(DataContractConfig::V2(DataContractConfigV2::default()));
    let errors: Vec<u32> = stored
        .validate_update(&lowered, &BlockInfo::default(), &TEST_PLATFORM_V5)
        .expect("the update is judged")
        .errors
        .iter()
        .map(ErrorWithCode::code)
        .collect();
    assert_eq!(errors, vec![40002]);
}
