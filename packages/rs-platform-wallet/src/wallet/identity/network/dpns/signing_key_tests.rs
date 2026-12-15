use super::super::key_selection::tests::{bound_key, identity, key, signature_refusal_of};
use super::super::signing_key::tests::{wallet_with_identity_on, KeyFilter};
use super::*;
use dpp::consensus::signature::SignatureError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::KeyType;
use dpp::platform_value::Value;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned};

/// Platform checks the preorder and the domain each as its own document type, so a key
/// bound to a contract group needs DPNS to hold those two types in the group (or the whole
/// contract), not the whole contract alone.
#[test]
fn should_ask_a_group_bound_key_only_for_the_memberships_platform_checks() {
    use dpp::contract_group::ContractGroupMember;

    let dpns = SystemDataContract::DPNS.id();
    let group_id = Identifier::from([0x77; 32]);
    let group_bound = bound_key(
        1,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::ContractGroup { id: group_id }),
    );
    assert_eq!(
        dpns_registration_scope(dpns).bounds_check(&group_bound),
        SigningBoundsCheck::RequiresContractGroupMemberships {
            contract_group_id: group_id,
            contract_id: dpns,
            members: vec![
                ContractGroupMember::DocumentType("preorder".to_string()),
                ContractGroupMember::DocumentType("domain".to_string()),
            ],
        }
    );
}

#[test]
fn should_register_with_a_key_that_covers_both_dpns_document_types() {
    let dpns = SystemDataContract::DPNS.id();
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: dpns,
                document_type_name: "domain".to_string(),
            }),
        ),
        bound_key(
            2,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContract { id: dpns }),
        ),
    ]);
    let chosen = dpns_registration_signing_key(
        &identity,
        &KeyFilter(|_| true),
        SecurityLevel::HIGH,
        dpns,
        &StoppedKeyTypes::none(),
    )
    .unwrap();
    assert_eq!(
        chosen.map(|key| key.id()),
        Some(2),
        "a key bound to `domain` cannot sign the `preorder` document"
    );
}

/// A mock SDK on a network that stores `dpns` as its DPNS contract.
async fn sdk_storing_dpns(dpns: &DataContract) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(dpns.id(), Some(dpns.clone()))
        .await
        .unwrap();
    sdk
}

/// The DPNS contract the SDK bundles for the latest protocol version.
fn bundled_dpns() -> DataContract {
    load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
        .expect("bundled DPNS contract")
}

/// The latest DPNS contract with `domain` and its consumer `tombstone` requiring
/// CRITICAL, while `preorder` stays HIGH: what a network upgrade could store.
fn dpns_with_critical_domain() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut format = DataContractInSerializationFormat::try_from_platform_versioned(
        bundled_dpns(),
        platform_version,
    )
    .expect("serialization format")
    .into_schema_form();
    for document_type in ["domain", "tombstone"] {
        format
            .document_schemas_mut()
            .expect("schema form")
            .get_mut(document_type)
            .expect("document type schema")
            .set_value(
                "signatureSecurityLevelRequirement",
                Value::U8(SecurityLevel::CRITICAL as u8),
            )
            .expect("schema is a map");
    }
    DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
        .expect("a valid contract")
}

#[tokio::test]
async fn should_refuse_an_explicit_registration_key_before_signing() {
    let identity = identity(vec![key(0, SecurityLevel::MASTER)]);
    let wallet =
        wallet_with_identity_on(sdk_storing_dpns(&bundled_dpns()).await, identity.clone()).await;
    let bound_to_domain = bound_key(
        1,
        SecurityLevel::HIGH,
        Some(ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::DPNS.id(),
            document_type_name: "domain".to_string(),
        }),
    );
    // `KeyFilter` panics if anything is signed
    let register = |key: IdentityPublicKey| {
        wallet.identity().register_name_with_signer(
            identity.clone(),
            "alice",
            key,
            None,
            KeyFilter(|_| true),
        )
    };
    let error = register(bound_to_domain).await.unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&error),
            Some(SignatureError::ContractBoundedKeyOutOfBoundsError(_))
        ),
        "a key bound to `domain` cannot sign the `preorder` document: {error:?}"
    );
    let error = register(key(0, SecurityLevel::MASTER)).await.unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&error),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ),
        "MASTER is refused on document writes: {error:?}"
    );
    let mut hash160 = key(2, SecurityLevel::HIGH);
    hash160.set_key_type(KeyType::ECDSA_HASH160);
    let error = register(hash160).await.unwrap_err();
    assert!(
        matches!(error, dash_sdk::Error::DapiClientError(_)),
        "Platform verifies an ECDSA_HASH160 signature, so the request goes out: {error:?}"
    );
}

#[tokio::test]
async fn should_check_the_registration_key_against_the_contract_the_registration_submits() {
    // The SDK bundles a DPNS contract requiring HIGH; the network stores one whose
    // `domain` requires CRITICAL, which the registration's documents are built against
    let identity = identity(vec![key(0, SecurityLevel::MASTER)]);
    let wallet = wallet_with_identity_on(
        sdk_storing_dpns(&dpns_with_critical_domain()).await,
        identity.clone(),
    )
    .await;
    let error = wallet
        .identity()
        .register_name_with_signer(
            identity,
            "alice",
            key(1, SecurityLevel::HIGH),
            None,
            KeyFilter(|_| true),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            signature_refusal_of(&error),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ),
        "a HIGH key cannot sign a `domain` the stored contract requires CRITICAL for: \
             {error:?}"
    );
}

/// The DPNS contract read fails before the key is chosen or anything is signed, so the
/// registration sent nothing.
#[tokio::test]
async fn should_class_a_failed_dpns_contract_read_as_not_sent() {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let wallet = wallet_with_identity_on(
        sdk,
        identity(vec![
            key(0, SecurityLevel::MASTER),
            key(1, SecurityLevel::HIGH),
        ]),
    )
    .await;
    let error = wallet
        .identity()
        .register_name_with_external_signer(
            &Identifier::from([1; 32]),
            "alice",
            None,
            &KeyFilter(|_| true),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        crate::PaymentDelivery::NotSent,
        "{error:?}"
    );
}

#[tokio::test]
async fn should_select_the_registration_key_by_the_contract_the_registration_submits() {
    let wallet = wallet_with_identity_on(
        sdk_storing_dpns(&dpns_with_critical_domain()).await,
        identity(vec![
            key(0, SecurityLevel::MASTER),
            key(1, SecurityLevel::HIGH),
        ]),
    )
    .await;
    let identity_id = Identifier::from([1; 32]);
    let error = wallet
        .identity()
        .register_name_with_external_signer(&identity_id, "alice", None, &KeyFilter(|_| true))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            PlatformWalletError::NoUsableSigningKey { security_levels, .. }
                if *security_levels
                    == SecurityLevel::CRITICAL.document_signing_levels()
        ),
        "only a CRITICAL key can sign a `domain` the stored contract requires CRITICAL \
             for: {error:?}"
    );
}
