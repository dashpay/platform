//! An identity the document type's permissions grant an action on a document another identity
//! owns signs that action with its own key and identity contract nonce: every builder that
//! acts on a stored document reserves the signer's nonce, which Platform checks against the
//! identity the batch names.

use crate::platform::documents::transitions::{
    DocumentDeleteTransitionBuilder, DocumentEraseTransitionBuilder,
    DocumentReplaceTransitionBuilder, DocumentSetPriceTransitionBuilder,
    DocumentTransferTransitionBuilder,
};
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::transfer_document::prepare_transfer_state_transition;
use crate::platform::transition::update_price_of_document::prepare_price_update_state_transition;
use crate::sdk::put_test_support::CountingSigner;
use crate::{Error, SdkBuilder};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::sync::Arc;

const EDITOR: Identifier = Identifier::new([2; 32]);
const RECIPIENT: Identifier = Identifier::new([3; 32]);
const DOCUMENT_TYPE: &str = "domain";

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
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, version).expect("the DPNS contract"),
    );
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

/// Before protocol version 16 no builder signs as another identity, and it refuses before the
/// signer's nonce is reserved: the mock SDK holds no nonce, so a builder reading one first would
/// fail with the mock's error instead.
#[tokio::test]
async fn should_refuse_to_sign_as_another_identity_before_reserving_a_nonce_at_protocol_15() {
    let version = PlatformVersion::get(15).expect("protocol version 15");
    let sdk = SdkBuilder::new_mock()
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
    let refused = DocumentReplaceTransitionBuilder::new(
        contract.clone(),
        DOCUMENT_TYPE.to_string(),
        document,
    )
    .with_state_transition_creation_options(options)
    .sign(&sdk, &key, &signer, version)
    .await;
    assert!(
        matches!(
            refused,
            Err(Error::Protocol(dpp::ProtocolError::NotSupported(_)))
        ),
        "expected the version refusal, got {refused:?}"
    );
}
