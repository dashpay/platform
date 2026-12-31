//! The list elements the `contains` conditions of a document type's rules may look through
//! when they judge a write (protocol version 16), which the write is charged for: counted
//! for the rules that judge it, over the lists they are judged against.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::methods::DocumentTypeV0Methods;
use crate::data_contract::document_type::property_constraints::{
    condition_list_reads, most_condition_list_reads, DocumentSystemValues, StoredDocument,
    StoredSystemValues, StoredVersion, SystemChange,
};
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::{platform_value, Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// A `group` type with three typed arrays and a rule or two looking among each:
/// `ownerIsMember` (one `contains` over `members`, reading the owner, which a transfer
/// changes), `plainLabels` (two over `labels`, the second never reached when the first
/// holds), `keepsItsFirstTier` (one over `tiers` and one over the stored version's), and,
/// in `deleteConstraints`, `notPinned` (one over `labels`).
fn group_contract() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract
        .set_document_schema(
            "group",
            platform_value!({
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "transferable": 1,
                "properties": {
                    "members": {
                        "type": "array",
                        "maxItems": 8,
                        "items": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier"
                        },
                        "position": 0
                    },
                    "labels": {
                        "type": "array",
                        "maxItems": 8,
                        "items": { "type": "string", "maxLength": 10 },
                        "position": 1
                    },
                    "tiers": {
                        "type": "array",
                        "maxItems": 8,
                        "items": { "type": "integer", "minimum": 0 },
                        "position": 2
                    },
                    "tier": { "type": "integer", "minimum": 0, "position": 3 }
                },
                "propertyConstraints": {
                    "keepsItsFirstTier": {
                        "anyOf": [
                            { "absent": "$old.tier" },
                            { "allOf": [
                                { "contains": ["tiers", "$old.tier"] },
                                { "contains": ["$old.tiers", "$old.tier"] }
                            ] }
                        ]
                    },
                    "ownerIsMember": {
                        "anyOf": [{ "absent": "members" }, { "contains": ["members", "$ownerId"] }]
                    },
                    "plainLabels": {
                        "not": {
                            "anyOf": [
                                { "contains": ["labels", { "const": "used" }] },
                                { "contains": ["labels", { "const": "old" }] }
                            ]
                        }
                    }
                },
                "deleteConstraints": {
                    "notPinned": { "not": { "contains": ["labels", { "const": "pinned" }] } }
                },
                "additionalProperties": false
            }),
            true,
            &mut Vec::new(),
            platform_version,
        )
        .expect("expected the document type to register");
    contract
}

fn text(text: &str) -> Value {
    Value::Text(text.to_string())
}

/// A group's properties: `members` identifiers, `labels` strings and `tiers` integers.
fn group(members: usize, labels: usize, tiers: usize) -> BTreeMap<String, Value> {
    BTreeMap::from([
        (
            "members".to_string(),
            Value::Array(
                (0..members)
                    .map(|member| Value::Identifier([member as u8 + 1; 32]))
                    .collect(),
            ),
        ),
        (
            "labels".to_string(),
            Value::Array(
                (0..labels)
                    .map(|label| text(&format!("label{label}")))
                    .collect(),
            ),
        ),
        (
            "tiers".to_string(),
            Value::Array((0..tiers).map(|tier| Value::U64(tier as u64)).collect()),
        ),
        ("tier".to_string(), Value::U64(0)),
    ])
}

fn stored_system() -> StoredSystemValues {
    StoredSystemValues {
        owner_id: Identifier::new([1; 32]),
        ..Default::default()
    }
}

/// A create is judged against every rule, with no stored version: each `contains` counts
/// the elements of its own list, the second of `plainLabels` although the judging stops at
/// the first when it holds, and the stored list counts none.
#[test]
fn should_count_the_elements_of_every_list_the_rules_judging_a_create_look_in() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let created = DocumentSystemValues {
        consensus: true,
        ..DocumentSystemValues::created_by(Identifier::new([1; 32]))
    };
    for (members, labels, tiers) in [(0, 0, 0), (1, 0, 0), (3, 5, 2), (8, 8, 8)] {
        let elements = document_type
            .property_constraint_list_reads(
                &group(members, labels, tiers),
                &created,
                platform_version,
            )
            .expect("the count");
        // `tiers` once, `members` once, `labels` twice
        assert_eq!(
            elements,
            (tiers + members + 2 * labels) as u64,
            "{members} members, {labels} labels, {tiers} tiers"
        );
    }

    // A property the document leaves out holds no element
    assert_eq!(
        document_type
            .property_constraint_list_reads(&BTreeMap::new(), &created, platform_version)
            .expect("the count"),
        0
    );
}

/// A replace is judged with the stored version's properties under `$old`: the `contains`
/// over `$old.tiers` counts the stored list, whatever the written one holds.
#[test]
fn should_count_the_list_of_the_stored_version_a_rule_reads() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let replaced = |stored: BTreeMap<String, Value>| DocumentSystemValues {
        consensus: true,
        stored: Some(StoredVersion::Present(Box::new(StoredDocument {
            properties: Some(stored),
            system: stored_system(),
        }))),
        ..DocumentSystemValues::owned_by(Identifier::new([1; 32]))
    };
    let elements = document_type
        .property_constraint_list_reads(
            &group(2, 1, 3),
            &replaced(group(8, 8, 7)),
            platform_version,
        )
        .expect("the count");
    // Written: 3 tiers, 2 members, 1 label twice. Stored: 7 tiers
    assert_eq!(elements, 3 + 2 + 2 + 7);

    // A stored version given without its properties counts none of its lists
    let without_properties = DocumentSystemValues {
        consensus: true,
        stored: Some(StoredVersion::without_properties(stored_system())),
        ..DocumentSystemValues::owned_by(Identifier::new([1; 32]))
    };
    assert_eq!(
        document_type
            .property_constraint_list_reads(&group(2, 1, 3), &without_properties, platform_version)
            .expect("the count"),
        3 + 2 + 2
    );
}

/// A change of some fields only (a moderator's) is judged against the rules reading one of
/// them, and counts the lists of those rules alone.
#[test]
fn should_count_the_lists_of_the_rules_a_change_of_some_fields_is_judged_against() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let changing = |fields: &[&str]| DocumentSystemValues {
        consensus: true,
        changed_fields: Some(fields.iter().map(|field| field.to_string()).collect()),
        ..DocumentSystemValues::owned_by(Identifier::new([1; 32]))
    };
    let count = |fields: &[&str]| {
        document_type
            .property_constraint_list_reads(&group(3, 5, 2), &changing(fields), platform_version)
            .expect("the count")
    };
    assert_eq!(count(&["labels"]), 2 * 5);
    assert_eq!(count(&["members"]), 3);
    assert_eq!(count(&["members", "labels"]), 3 + 2 * 5);
    assert_eq!(count(&["tier"]), 2);
}

/// A transfer is judged against the rules reading what it changes, the owner among them, and
/// a price update against those reading the update time: the lists of the others are not
/// looked through, and not counted.
#[test]
fn should_count_the_lists_of_the_rules_a_system_change_can_break() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let system = DocumentSystemValues {
        consensus: true,
        ..DocumentSystemValues::owned_by(Identifier::new([9; 32]))
    };
    let count = |change| {
        document_type
            .property_constraint_list_reads_for_system_change(
                &group(3, 5, 2),
                &system,
                change,
                platform_version,
            )
            .expect("the count")
    };
    // `ownerIsMember` alone reads the owner
    assert_eq!(count(SystemChange::Transfer), 3);
    assert_eq!(count(SystemChange::PriceUpdate), 0);
    assert_eq!(count(SystemChange::Restore), 0);
}

/// A delete is judged against every rule of `deleteConstraints`, over the stored document.
#[test]
fn should_count_the_lists_the_delete_rules_look_in() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    assert_eq!(
        document_type
            .delete_constraint_list_reads(&Value::from(group(3, 5, 2)), platform_version)
            .expect("the count"),
        5
    );
}

/// The count is what judging can read at most: a rule that holds at its first condition
/// counts the lists of its others, and one judged on its own counts as within a type.
#[test]
fn should_count_a_condition_judged_on_its_own() {
    let platform_version = PlatformVersion::latest();
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let rule = &document_type.property_constraints()["plainLabels"];
    assert_eq!(rule.contains_count(), 2);
    assert!(rule.looks_through_a_list());
    let data = Value::from(group(0, 6, 0));
    assert_eq!(rule.list_elements_read(&data, u64::MAX), 12);
    // No list counts more than the most given
    assert_eq!(rule.list_elements_read(&data, 4), 8);
    assert_eq!(
        condition_list_reads(rule, &data, platform_version).expect("the count"),
        12
    );
    // A condition may be judged before the schema is checked, so every element counts, also
    // of a list longer than a typed array may be
    let most = usize::from(platform_version.system_limits.max_typed_array_items);
    assert_eq!(
        condition_list_reads(rule, &Value::from(group(0, 2 * most, 0)), platform_version)
            .expect("the count"),
        4 * most as u64
    );
    // What is reserved for it without its document: the longest list for each `contains`
    assert_eq!(
        most_condition_list_reads(rule, platform_version).expect("the most"),
        2 * most as u64
    );
    // Anything but an array where the rule looks holds no element
    let not_a_list = Value::Map(vec![(text("labels"), text("used"))]);
    assert_eq!(rule.list_elements_read(&not_a_list, u64::MAX), 0);
}

/// A write is charged before its schema is checked, so a list longer than any typed array
/// may be, which that check refuses and no rule then looks through, counts as the longest
/// one a rule can look through.
#[test]
fn should_count_a_list_the_schema_refuses_as_the_longest_a_rule_looks_through() {
    let platform_version = PlatformVersion::latest();
    let most = usize::from(platform_version.system_limits.max_typed_array_items);
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let created = DocumentSystemValues {
        consensus: true,
        ..DocumentSystemValues::created_by(Identifier::new([1; 32]))
    };
    let count = |labels: usize| {
        document_type
            .property_constraint_list_reads(&group(0, labels, 0), &created, platform_version)
            .expect("the count")
    };
    assert_eq!(count(most), 2 * most as u64);
    assert_eq!(count(most + 1), 2 * most as u64);
    assert_eq!(count(20 * most), 2 * most as u64);
}

/// Before protocol version 16 nothing is counted, so nothing is charged: the rules judge a
/// write there as they did.
#[test]
fn should_count_nothing_before_protocol_version_16() {
    let contract = group_contract();
    let document_type = contract
        .document_type_for_name("group")
        .expect("the group type");
    let system = DocumentSystemValues {
        consensus: true,
        ..DocumentSystemValues::created_by(Identifier::new([1; 32]))
    };
    let data = group(8, 8, 8);
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("the protocol version");
        assert_eq!(
            document_type
                .property_constraint_list_reads(&data, &system, platform_version)
                .expect("the count"),
            0
        );
        assert_eq!(
            document_type
                .property_constraint_list_reads_for_system_change(
                    &data,
                    &system,
                    SystemChange::Transfer,
                    platform_version
                )
                .expect("the count"),
            0
        );
        assert_eq!(
            document_type
                .referencing_property_constraint_list_reads(
                    &data,
                    &BTreeMap::new(),
                    &system,
                    platform_version
                )
                .expect("the count"),
            0
        );
        assert_eq!(
            document_type
                .delete_constraint_list_reads(&Value::from(data.clone()), platform_version)
                .expect("the count"),
            0
        );
        assert_eq!(
            condition_list_reads(
                &document_type.property_constraints()["plainLabels"],
                &Value::from(data.clone()),
                platform_version
            )
            .expect("the count"),
            0
        );
    }
}
