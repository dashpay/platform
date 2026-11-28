use super::*;
use crate::data_contract::document_type::property_constraints::{
    ConstraintComparison, PropertyConstraint,
};
use bincode::config;

fn sample_permissions() -> DocumentPermissions {
    DocumentPermissions {
        rules: BTreeMap::from([
            (
                "authorEdits".to_string(),
                PermissionRule {
                    subjects: vec![PermissionSubject::Owner],
                    actions: BTreeSet::from([DocumentAction::Replace]),
                    fields: Some(PermissionFields::Named(BTreeSet::from(
                        ["body".to_string()],
                    ))),
                    when: None,
                },
            ),
            (
                "editorsFix".to_string(),
                PermissionRule {
                    subjects: vec![
                        PermissionSubject::ContractOwner,
                        PermissionSubject::Role("editors".to_string()),
                    ],
                    actions: BTreeSet::from([DocumentAction::Replace, DocumentAction::Delete]),
                    fields: Some(PermissionFields::All),
                    when: Some(PropertyConstraint::IdentifierCompareProperties {
                        comparison: ConstraintComparison::Equal,
                        left: "$actorId".to_string(),
                        right: "$old.$ownerId".to_string(),
                    }),
                },
            ),
        ]),
        roles: BTreeMap::from([(
            "editors".to_string(),
            DocumentPropertyReferenceTarget::Identity,
        )]),
    }
}

#[test]
fn should_read_back_the_permissions_it_stores() {
    let permissions = sample_permissions();
    let stored = StoredPermissions::from(&permissions);
    let bytes = bincode::encode_to_vec(&stored, config::standard()).expect("encodes");
    let (decoded, read): (StoredPermissions, usize) =
        bincode::decode_from_slice(&bytes, config::standard()).expect("decodes");
    assert_eq!(read, bytes.len());
    assert_eq!(
        DocumentPermissions::try_from(decoded).expect("reads back"),
        permissions
    );
}

#[test]
fn should_refuse_stored_rules_listing_an_action_twice() {
    let mut stored = StoredPermissions::from(&sample_permissions());
    let rule = stored
        .rules
        .get_mut("authorEdits")
        .expect("the sample has the rule");
    rule.actions.push(StoredAction::Replace);
    assert!(matches!(
        DocumentPermissions::try_from(stored),
        Err(ProtocolError::CorruptedSerialization(_))
    ));
}
