use crate::{
    contracts::register,
    fixtures::contracts::{contacts, nice_documents, notes, yappr},
    identity::{key_set, signer},
};
use dash_sdk::platform::ContextProvider;
use dpp::{
    dashcore::Network,
    data_contract::{
        accessors::v0::{DataContractV0Getters, DataContractV0Setters},
        config::v0::DataContractConfigGettersV0,
        document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters},
        serialized_version::DataContractInSerializationFormat,
        storage_requirements::keys_for_document_type::StorageKeyRequirements,
    },
    document::{
        serialization_traits::DocumentPlatformConversionMethodsV0, Document, DocumentV0,
        DocumentV0Getters,
    },
    identity::{
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, signer::Signer, KeyType,
        Purpose::*, SecurityLevel::*,
    },
    platform_value::Value,
    prelude::{DataContract, Identifier},
    state_transition::public_key_in_creation::IdentityPublicKeyInCreation,
    version::PlatformVersion,
};
use rand::{rngs::StdRng, SeedableRng};
use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;

#[test]
fn should_validate_the_index_only_contract() {
    let contract = yappr(Identifier::from([42; 32]), PlatformVersion::latest()).unwrap();
    let like = contract.document_type_for_name("like").unwrap();
    assert!(like.index_only());
    assert_eq!(like.indexes().len(), 3);
    assert!(!contract
        .document_type_for_name("post")
        .unwrap()
        .index_only());
}

#[test]
fn should_validate_the_erasable_notes_contract() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let contract = notes(Identifier::from([42; 32]), pv).unwrap();
        let note = contract.document_type_for_name("note").unwrap();
        assert!(note.documents_keep_history() && note.documents_can_be_erased());
    }
}

#[tokio::test]
async fn should_create_valid_signing_keys_for_both_protocols() {
    for (pv, master_ty, ty) in [
        (
            PlatformVersion::latest(),
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_65,
        ),
        (
            PlatformVersion::get(15).unwrap(),
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_SECP256K1,
        ),
    ] {
        let keys = key_set(&mut StdRng::seed_from_u64(123), pv).unwrap();
        let signer = signer(&keys);
        assert_eq!(keys.len(), 4);
        let mut creation = Vec::new();
        for (i, (key, _)) in keys.iter().enumerate() {
            assert_eq!(
                (
                    key.id(),
                    key.key_type(),
                    key.security_level(),
                    key.purpose()
                ),
                (
                    i as u32,
                    if i == 0 { master_ty } else { ty },
                    [MASTER, CRITICAL, HIGH, CRITICAL][i],
                    if i == 3 { TRANSFER } else { AUTHENTICATION }
                )
            );
            signer.sign(key, b"fixture").await.unwrap();
            creation.push(IdentityPublicKeyInCreation::from(key));
        }
        let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            &creation, true, pv,
        )
        .unwrap();
        assert!(result.is_valid(), "{result:?}");
    }
}

#[test]
fn should_register_only_the_latest_contract_with_its_document_types() {
    let pv = PlatformVersion::latest();
    let provider = TrustedHttpContextProvider::new_with_url(
        Network::Regtest,
        "http://127.0.0.1:1".into(),
        10.try_into().unwrap(),
    )
    .unwrap();
    let c = nice_documents(Identifier::from([42; 32]), 1, pv).unwrap();
    assert_eq!(c.document_types().len(), 3);
    let cfg = c.config();
    assert!(cfg.keeps_history() && cfg.documents_mutable_contract_default());
    assert!(
        !cfg.can_be_deleted() && !cfg.readonly() && !cfg.documents_keep_history_contract_default()
    );
    for (name, count) in [
        ("niceDocument", 0),
        ("withByteArrays", 1),
        ("indexedDocument", 6),
    ] {
        assert_eq!(
            c.document_type_for_name(name).unwrap().indexes().len(),
            count
        );
    }
    let lookup = || provider.get_data_contract(c.id_ref(), pv).unwrap();
    assert!(lookup().is_none());
    register(&provider, &c);
    assert_eq!(lookup().unwrap().version(), 1);
    let mut v2 = c.clone();
    v2.set_version(2);
    v2.document_types_mut().insert(
        "extra".into(),
        c.document_type_cloned_for_name("niceDocument").unwrap(),
    );
    register(&provider, &v2);
    assert!(lookup().unwrap().has_document_type_for_name("extra"));
    register(&provider, &c);
    assert_eq!(lookup().unwrap().version(), 2);
}

#[test]
fn should_validate_the_contacts_contract_and_index_both_key_purposes() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let fixture = contacts(Identifier::from([42; 32]), pv).unwrap();
        let wire =
            DataContractInSerializationFormat::try_from_data_contract_for_transition(&fixture, pv)
                .unwrap();
        let contract =
            DataContract::try_from_platform_versioned(wire, true, &mut vec![], pv).unwrap();
        let profile = contract.document_type_for_name("profile").unwrap();
        assert!(profile.documents_mutable());
        assert!(profile.indexes()["ownerId"].unique);
        let contact = contract.document_type_for_name("contact").unwrap();
        assert!(contact.documents_can_be_deleted());
        assert!(contact.indexes()["ownerIdToUserId"].unique);
        let latest = Some(StorageKeyRequirements::MultipleReferenceToLatest);
        assert_eq!(contact.requires_identity_encryption_bounded_key(), latest);
        assert_eq!(contact.requires_identity_decryption_bounded_key(), latest);
        let keys = key_set(&mut StdRng::seed_from_u64(123), pv).unwrap();
        let request = Document::V0(DocumentV0 {
            revision: Some(1),
            properties: [
                ("toUserId".into(), Value::Identifier([7; 32])),
                ("publicKey".into(), Value::Bytes(keys[0].0.data().to_vec())),
            ]
            .into(),
            ..Default::default()
        });
        let bytes = request.serialize(contact, &contract, pv).unwrap();
        let stored = Document::from_bytes(&bytes, contact, pv).unwrap();
        assert_eq!(stored.properties(), request.properties());
    }
}
