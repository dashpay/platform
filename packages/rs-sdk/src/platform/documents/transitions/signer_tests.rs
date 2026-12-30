//! An identity the document type's permissions grant an action on a document another identity
//! owns signs that action with its own key and identity contract nonce: every builder that
//! acts on a stored document reserves the signer's nonce, which Platform checks against the
//! identity the batch names.

use crate::platform::documents::transitions::{
    DocumentCreateTransitionBuilder, DocumentDeleteTransitionBuilder,
    DocumentEraseTransitionBuilder, DocumentReplaceTransitionBuilder,
    DocumentSetPriceTransitionBuilder, DocumentTransferTransitionBuilder,
};
use crate::platform::transition::batch::{BatchBuilder, BatchError, BatchItem, DocumentAction};
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::transfer_document::prepare_transfer_state_transition;
use crate::platform::transition::update_price_of_document::prepare_price_update_state_transition;
use crate::sdk::put_test_support::CountingSigner;
use crate::{Error, SdkBuilder};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contract::DataContract;
use dpp::document::{DocumentV0Getters, DocumentV0Setters, INITIAL_REVISION};
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v2::v2_methods::DocumentBaseTransitionV2Methods;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tests::fixtures::document_permissions::dpns_like;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::sync::Arc;

const EDITOR: Identifier = Identifier::new([2; 32]);
const RECIPIENT: Identifier = Identifier::new([3; 32]);
const DOCUMENT_TYPE: &str = "domain";

/// A DPNS-like contract whose `domain` type declares permissions: another identity's action on
/// a document is one only such a type may grant.
fn permission_contract(version: &PlatformVersion) -> Arc<DataContract> {
    Arc::new(
        DataContract::from_json(dpns_like(), true, version)
            .expect("the DPNS-like contract registers"),
    )
}

/// The identity a signed transition names, which its nonce and signature are checked against.
fn signed_as(built: &str, transition: Result<StateTransition, Error>) -> Identifier {
    match transition {
        Ok(StateTransition::Batch(batch)) => batch.owner_id(),
        Ok(other) => panic!("{built}: expected a document batch, got {other:?}"),
        Err(error) => panic!("{built}: {error}"),
    }
}

/// The SDK knows only the editor's identity contract nonce, so a builder that reserves the
/// document owner's instead fails to sign.
#[tokio::test]
async fn should_reserve_the_signers_nonce_for_each_action_on_anothers_document() {
    let version = PlatformVersion::latest();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .expect("a mock SDK");
    let contract = permission_contract(version);
    sdk.mock()
        .expect_fetch(
            (EDITOR, contract.id()),
            Some(IdentityContractNonceFetcher(7)),
        )
        .await
        .expect("expects the editor's identity contract nonce read");
    let document_type = contract
        .document_type_cloned_for_name(DOCUMENT_TYPE)
        .expect("the domain document type");
    let mut document = document_type
        .random_document(Some(1), version)
        .expect("a random domain");
    document.set_revision(Some(2));
    assert_ne!(document.owner_id(), EDITOR);
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
            .expect("an authentication key")
            .0;
    let signer = CountingSigner::default();
    let options = StateTransitionCreationOptions {
        signer_identity_id: Some(EDITOR),
        ..Default::default()
    };
    let put_settings = PutSettings {
        state_transition_creation_options: Some(options),
        ..Default::default()
    };
    let settings = Some(put_settings);
    let name = || DOCUMENT_TYPE.to_string();

    let signed = [
        (
            "replace builder",
            DocumentReplaceTransitionBuilder::new(contract.clone(), name(), document.clone())
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "delete builder",
            DocumentDeleteTransitionBuilder::from_document(contract.clone(), name(), &document)
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "erase builder",
            DocumentEraseTransitionBuilder::new(
                contract.clone(),
                name(),
                document.id(),
                document.owner_id(),
            )
            .with_state_transition_creation_options(options)
            .sign(&sdk, &key, &signer, version)
            .await,
        ),
        (
            "transfer builder",
            DocumentTransferTransitionBuilder::new(
                contract.clone(),
                name(),
                document.clone(),
                RECIPIENT,
            )
            .with_state_transition_creation_options(options)
            .sign(&sdk, &key, &signer, version)
            .await,
        ),
        (
            "set price builder",
            DocumentSetPriceTransitionBuilder::new(contract.clone(), name(), document.clone(), 100)
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        // The signer handed over in the put settings alone is the one each builder signs as
        (
            "replace builder with settings",
            DocumentReplaceTransitionBuilder::new(contract.clone(), name(), document.clone())
                .with_settings(put_settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "delete builder with settings",
            DocumentDeleteTransitionBuilder::from_document(contract.clone(), name(), &document)
                .with_settings(put_settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "transfer builder with settings",
            DocumentTransferTransitionBuilder::new(
                contract.clone(),
                name(),
                document.clone(),
                RECIPIENT,
            )
            .with_settings(put_settings)
            .sign(&sdk, &key, &signer, version)
            .await,
        ),
        (
            "set price builder with settings",
            DocumentSetPriceTransitionBuilder::new(contract.clone(), name(), document.clone(), 100)
                .with_settings(put_settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "put of a replacement",
            prepare_document_state_transition(
                &document,
                &sdk,
                document_type.clone(),
                None,
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
        (
            "document transfer",
            prepare_transfer_state_transition(
                &document,
                RECIPIENT,
                &sdk,
                document_type.clone(),
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
        (
            "document price update",
            prepare_price_update_state_transition(
                &document,
                100,
                &sdk,
                document_type.clone(),
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
    ];

    for (built, transition) in signed {
        assert_eq!(signed_as(built, transition), EDITOR, "{built}");
    }
}

/// Only its owner signs a create, on a type with permissions too, so every path that creates a
/// document refuses options naming another signer, before a nonce is reserved: the mock SDK holds
/// none, so a path reading one first would fail with the mock's error instead. A document put at
/// its first revision is a create, whatever its caller meant.
#[tokio::test]
async fn should_refuse_a_create_naming_another_signer_before_reserving_a_nonce() {
    let version = PlatformVersion::latest();
    let sdk = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .expect("a mock SDK");
    let contract = permission_contract(version);
    let document_type = contract
        .document_type_cloned_for_name(DOCUMENT_TYPE)
        .expect("the domain document type");
    let mut document = document_type
        .random_document(Some(1), version)
        .expect("a random domain");
    document.set_revision(Some(INITIAL_REVISION));
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
            .expect("an authentication key")
            .0;
    let signer = CountingSigner::default();
    let options = StateTransitionCreationOptions {
        signer_identity_id: Some(EDITOR),
        ..Default::default()
    };
    let settings = PutSettings {
        state_transition_creation_options: Some(options),
        ..Default::default()
    };
    let entropy = [7; 32];
    let builder = || {
        DocumentCreateTransitionBuilder::new(
            contract.clone(),
            DOCUMENT_TYPE.to_string(),
            document.clone(),
            entropy,
        )
    };

    let refused = [
        (
            "put of a first revision",
            prepare_document_state_transition(
                &document,
                &sdk,
                document_type.clone(),
                Some(entropy),
                key.clone(),
                None,
                &signer,
                Some(settings),
            )
            .await,
        ),
        (
            "create builder",
            builder()
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "create builder with settings",
            builder()
                .with_settings(settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        // These setters give the builder options of its own, which name no signer
        (
            "create builder with settings and a fee agreement",
            builder()
                .with_settings(settings)
                .with_action_fee_agreement(
                    DocumentActionFeeAgreementV0 {
                        owner: 1,
                        moderators: 0,
                        fee_multiplier: None,
                    }
                    .into(),
                )
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "create builder with settings and a contest fund",
            builder()
                .with_contest_fund(1)
                .with_settings(settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
    ];
    for (built, transition) in refused {
        assert!(
            matches!(
                transition,
                Err(Error::Protocol(dpp::ProtocolError::NotSupported(_)))
            ),
            "{built}: expected the owner-only refusal, got {transition:?}"
        );
    }

    let batch = BatchBuilder::new(document.owner_id(), u64::MAX)
        .with_item(BatchItem::Document {
            action: DocumentAction::Create { entropy },
            document: Box::new(document.clone()),
            document_type: document_type.as_ref(),
            payment: None,
            options,
        })
        .build(&sdk, &key, &signer, None)
        .await
        .err();
    assert!(
        matches!(&batch, Some(BatchError::Sdk(error))
            if matches!(error.as_ref(), Error::Protocol(dpp::ProtocolError::NotSupported(_)))),
        "batch create: expected the owner-only refusal, got {batch:?}"
    );
}

/// Before protocol version 16 no builder signs as another identity, and it refuses before the
/// signer's nonce is reserved: the mock SDK holds no nonce, so a builder reading one first would
/// fail with the mock's error instead. An erase, whose continuation any identity may send there,
/// is signed by naming the submitter as its owner.
#[tokio::test]
async fn should_refuse_to_sign_as_another_identity_before_reserving_a_nonce_at_protocol_15() {
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .expect("a mock SDK");
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, version).expect("the DPNS contract"),
    );
    let document_type = contract
        .document_type_cloned_for_name(DOCUMENT_TYPE)
        .expect("the domain document type");
    let mut document = document_type
        .random_document(Some(1), version)
        .expect("a random domain");
    document.set_revision(Some(2));
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
            .expect("an authentication key")
            .0;
    let signer = CountingSigner::default();
    let options = StateTransitionCreationOptions {
        signer_identity_id: Some(EDITOR),
        ..Default::default()
    };
    let erase = |owner_id| {
        DocumentEraseTransitionBuilder::new(
            contract.clone(),
            DOCUMENT_TYPE.to_string(),
            document.id(),
            owner_id,
        )
    };
    let refused = [
        DocumentReplaceTransitionBuilder::new(
            contract.clone(),
            DOCUMENT_TYPE.to_string(),
            document.clone(),
        )
        .with_state_transition_creation_options(options)
        .sign(&sdk, &key, &signer, version)
        .await,
        erase(document.owner_id())
            .with_state_transition_creation_options(options)
            .sign(&sdk, &key, &signer, version)
            .await,
    ];
    for refused in refused {
        assert!(
            matches!(
                refused,
                Err(Error::Protocol(dpp::ProtocolError::NotSupported(_)))
            ),
            "expected the version refusal, got {refused:?}"
        );
    }

    sdk.mock()
        .expect_fetch(
            (EDITOR, contract.id()),
            Some(IdentityContractNonceFetcher(7)),
        )
        .await
        .expect("expects the editor's identity contract nonce read");
    let continuation = erase(EDITOR).sign(&sdk, &key, &signer, version).await;
    assert_eq!(signed_as("erase continuation", continuation), EDITOR);
}

/// A fee agreement added with the builder's setter keeps the signer the put settings name: the
/// agreement is set on the options the builder resolves, not on fresh ones that would replace
/// the settings' and sign as the document's owner, whose nonce the mock SDK does not hold.
#[tokio::test]
async fn should_keep_the_settings_signer_when_a_fee_agreement_is_added() {
    let version = PlatformVersion::latest();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .expect("a mock SDK");
    let contract = permission_contract(version);
    sdk.mock()
        .expect_fetch(
            (EDITOR, contract.id()),
            Some(IdentityContractNonceFetcher(7)),
        )
        .await
        .expect("expects the editor's identity contract nonce read");
    let document_type = contract
        .document_type_cloned_for_name(DOCUMENT_TYPE)
        .expect("the domain document type");
    let mut document = document_type
        .random_document(Some(1), version)
        .expect("a random domain");
    document.set_revision(Some(2));
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
            .expect("an authentication key")
            .0;
    let signer = CountingSigner::default();
    let put_settings = PutSettings {
        state_transition_creation_options: Some(StateTransitionCreationOptions {
            signer_identity_id: Some(EDITOR),
            ..Default::default()
        }),
        ..Default::default()
    };
    let agreement: DocumentActionFeeAgreement = DocumentActionFeeAgreementV0 {
        owner: 1,
        moderators: 0,
        fee_multiplier: None,
    }
    .into();
    let name = || DOCUMENT_TYPE.to_string();

    let signed = [
        (
            "replace builder",
            DocumentReplaceTransitionBuilder::new(contract.clone(), name(), document.clone())
                .with_settings(put_settings)
                .with_action_fee_agreement(agreement)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "delete builder",
            DocumentDeleteTransitionBuilder::from_document(contract.clone(), name(), &document)
                .with_settings(put_settings)
                .with_action_fee_agreement(agreement)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "transfer builder",
            DocumentTransferTransitionBuilder::new(
                contract.clone(),
                name(),
                document.clone(),
                RECIPIENT,
            )
            .with_action_fee_agreement(agreement)
            .with_settings(put_settings)
            .sign(&sdk, &key, &signer, version)
            .await,
        ),
        (
            "set price builder",
            DocumentSetPriceTransitionBuilder::new(contract.clone(), name(), document.clone(), 100)
                .with_action_fee_agreement(agreement)
                .with_settings(put_settings)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
    ];

    for (built, transition) in signed {
        let transition = transition.unwrap_or_else(|error| panic!("{built}: {error}"));
        let StateTransition::Batch(batch) = &transition else {
            panic!("{built}: expected a document batch");
        };
        assert_eq!(batch.owner_id(), EDITOR, "{built}");
        let carried = batch.first_transition().and_then(|first| match first {
            BatchedTransitionRef::Document(document) => document.base().action_fee_agreement(),
            BatchedTransitionRef::Token(_) | BatchedTransitionRef::Share(_) => None,
        });
        assert_eq!(carried, Some(agreement), "{built} carries the agreement");
    }
}

/// On a document type without permissions only the document's owner signs a replace, delete,
/// transfer or price update, so a builder naming another signer refuses before that signer's
/// nonce is reserved: the mock SDK holds none, so a builder reading one first would fail with
/// the mock's error instead. An erase, which any identity may continue, is signed as asked.
#[tokio::test]
async fn should_refuse_another_signer_on_an_owner_only_type_before_reserving_a_nonce() {
    let version = PlatformVersion::latest();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .expect("a mock SDK");
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, version).expect("the DPNS contract"),
    );
    let document_type = contract
        .document_type_cloned_for_name(DOCUMENT_TYPE)
        .expect("the domain document type");
    assert!(document_type.permissions().is_none());
    let mut document = document_type
        .random_document(Some(1), version)
        .expect("a random domain");
    document.set_revision(Some(2));
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version)
            .expect("an authentication key")
            .0;
    let signer = CountingSigner::default();
    let options = StateTransitionCreationOptions {
        signer_identity_id: Some(EDITOR),
        ..Default::default()
    };
    let settings = Some(PutSettings {
        state_transition_creation_options: Some(options),
        ..Default::default()
    });
    let name = || DOCUMENT_TYPE.to_string();

    let refused = [
        (
            "replace builder",
            DocumentReplaceTransitionBuilder::new(contract.clone(), name(), document.clone())
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "delete builder",
            DocumentDeleteTransitionBuilder::from_document(contract.clone(), name(), &document)
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "transfer builder",
            DocumentTransferTransitionBuilder::new(
                contract.clone(),
                name(),
                document.clone(),
                RECIPIENT,
            )
            .with_state_transition_creation_options(options)
            .sign(&sdk, &key, &signer, version)
            .await,
        ),
        (
            "set price builder",
            DocumentSetPriceTransitionBuilder::new(contract.clone(), name(), document.clone(), 100)
                .with_state_transition_creation_options(options)
                .sign(&sdk, &key, &signer, version)
                .await,
        ),
        (
            "put of a replacement",
            prepare_document_state_transition(
                &document,
                &sdk,
                document_type.clone(),
                None,
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
        (
            "document transfer",
            prepare_transfer_state_transition(
                &document,
                RECIPIENT,
                &sdk,
                document_type.clone(),
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
        (
            "document price update",
            prepare_price_update_state_transition(
                &document,
                100,
                &sdk,
                document_type.clone(),
                key.clone(),
                None,
                &signer,
                settings,
            )
            .await,
        ),
    ];
    for (built, transition) in refused {
        assert!(
            matches!(
                transition,
                Err(Error::Protocol(dpp::ProtocolError::NotSupported(_)))
            ),
            "{built}: expected the owner-only refusal, got {transition:?}"
        );
    }

    sdk.mock()
        .expect_fetch(
            (EDITOR, contract.id()),
            Some(IdentityContractNonceFetcher(7)),
        )
        .await
        .expect("expects the editor's identity contract nonce read");
    let erase = DocumentEraseTransitionBuilder::new(
        contract.clone(),
        name(),
        document.id(),
        document.owner_id(),
    )
    .with_state_transition_creation_options(options)
    .sign(&sdk, &key, &signer, version)
    .await;
    assert_eq!(signed_as("erase builder", erase), EDITOR);
}
