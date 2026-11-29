use super::*;
use crate::data_contract::document_type::permissions::{
    RoleDocumentById, RoleDocumentKind, RoleOperands, MAX_ROLE_EXPRESSION_DECODE_DEPTH,
};
use crate::data_contract::document_type::property::DocumentPropertyReferenceTarget;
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
            RoleTarget::AnyOf(RoleOperands::new(vec![
                RoleTarget::Lookup(DocumentPropertyReferenceTarget::Identity),
                RoleTarget::ById(RoleDocumentById {
                    kind: RoleDocumentKind::Permanent,
                    contract_id: None,
                    document_type_name: "project".to_string(),
                    id_property: "projectId".to_string(),
                    property_agreement: BTreeMap::from([(
                        "$ownerId".to_string(),
                        "$ownerId".to_string(),
                    )]),
                    where_conditions: BTreeMap::new(),
                }),
            ])),
        )]),
    }
}

/// A role nested `depth` lists deep, around one by-id leaf.
fn role_nested(depth: usize) -> RoleTarget {
    let mut role = sample_permissions()
        .roles
        .remove("editors")
        .expect("the sample has the role");
    for _ in 1..depth {
        role = RoleTarget::AllOf(RoleOperands::new(vec![role]));
    }
    role
}

/// Bytes read back from state are untrusted: a role nested past the decoder's bound is refused
/// before the decoder's stack can run out, and one at the bound reads back.
#[test]
fn should_refuse_to_decode_a_role_nested_past_the_decode_bound() {
    let at_bound = role_nested(MAX_ROLE_EXPRESSION_DECODE_DEPTH);
    let bytes = bincode::encode_to_vec(&at_bound, config::standard()).expect("encodes");
    let (decoded, _): (RoleTarget, usize) =
        bincode::decode_from_slice(&bytes, config::standard()).expect("decodes at the bound");
    assert_eq!(decoded, at_bound);

    let past_bound = role_nested(MAX_ROLE_EXPRESSION_DECODE_DEPTH + 1);
    let bytes = bincode::encode_to_vec(&past_bound, config::standard()).expect("encodes");
    let refused: Result<(RoleTarget, usize), _> =
        bincode::decode_from_slice(&bytes, config::standard());
    assert!(refused.is_err());
    // The depth a refused decode reached is released: the next decode starts from the top
    let (decoded, _): (RoleTarget, usize) = bincode::decode_from_slice(
        &bincode::encode_to_vec(&at_bound, config::standard()).expect("encodes"),
        config::standard(),
    )
    .expect("decodes after a refusal");
    assert_eq!(decoded, at_bound);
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

mod stored_form {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use crate::data_contract::DataContract;
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
    use crate::tests::fixtures::document_permissions::{club, dpns_like};
    use crate::util::hash::hash_single;
    use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;
    use serde_json::Value as JsonValue;

    fn registered(contract: JsonValue) -> DataContract {
        let value = platform_value::to_value(contract).expect("the contract converts");
        DataContract::from_value(value, true, &TEST_PLATFORM_V5).expect("the contract registers")
    }

    fn compiled(
        document_type: DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> DocumentTypeInSerializationFormat {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type,
            None,
            platform_version,
        )
        .expect("the type compiles")
    }

    /// The bytes generation 1 stores for the club's `event` type, pinned when the generation
    /// was introduced: length and SHA-256. A reorder of a stored enum or field changes them.
    #[test]
    fn should_store_generation_1_as_pinned_and_read_it_back() {
        let contract = registered(club());
        let event = contract.document_type_for_name("event").expect("event");
        let form = compiled(event, &TEST_PLATFORM_V5);
        assert!(matches!(form, DocumentTypeInSerializationFormat::V1(_)));
        let bytes = form.serialize_to_bytes().expect("the form serializes");
        assert_eq!(bytes.len(), 393);
        assert_eq!(
            hex::encode(hash_single(&bytes)),
            "b71ff49e12a19427071ac4ced6bbeab08401718a543f230f5be7a8fda3525081"
        );
        // Read as state reads it: the untrusted decoder, nothing left over
        let decoded = DocumentTypeInSerializationFormat::deserialize_from_bytes_untrusted(&bytes)
            .expect("the stored form decodes");
        assert_eq!(decoded, form);
        assert!(decoded
            .is_compiled_from(event, None, &TEST_PLATFORM_V5)
            .expect("the comparison runs"));
        let read_back = decoded
            .into_document_type("event", contract.id(), event.schema().clone())
            .expect("the stored form reads back");
        assert_eq!(read_back.as_ref(), event);
    }

    /// A type without permissions is stored in generation 1 as in generation 0 with one byte
    /// more, the `None` of its permissions.
    #[test]
    fn should_store_a_type_without_permissions_one_byte_more_than_generation_0() {
        let contract = registered(dpns_like());
        let registrar = contract
            .document_type_for_name("registrar")
            .expect("registrar");
        let mut generation_0 = TEST_PLATFORM_V5.clone();
        generation_0
            .dpp
            .contract_versions
            .contract_storage_document_type_version = 0;
        let v0 = compiled(registrar, &generation_0)
            .serialize_to_bytes()
            .expect("generation 0 serializes");
        let v1 = compiled(registrar, &TEST_PLATFORM_V5)
            .serialize_to_bytes()
            .expect("generation 1 serializes");
        assert_eq!(v1.len(), v0.len() + 1);
        assert_eq!(v1.last(), Some(&0), "the permissions are stored as None");
        assert_eq!(
            v1[1..v1.len() - 1],
            v0[1..],
            "generation 0's bytes, under the new tag"
        );
    }
}
