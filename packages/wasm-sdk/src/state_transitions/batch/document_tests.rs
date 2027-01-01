//! Exercise the exported builder with real JS options and a cached contract.
//! Only the contract nonce is fetched, through the mock transport.

use super::*;
use crate::context_provider::WasmTrustedContext;
use dash_sdk::dpp::dashcore::{Network, PrivateKey};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
use dash_sdk::dpp::document::DocumentV0;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::{
    document_purchase_transition::v0::v0_methods::DocumentPurchaseTransitionV0Methods,
    document_transfer_transition::v0::v0_methods::DocumentTransferTransitionV0Methods,
    document_transition::{DocumentTransition, DocumentTransitionV0Methods},
    document_update_price_transition::v0::v0_methods::DocumentUpdatePriceTransitionV0Methods,
    BatchedTransition,
};
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v2::v2_methods::DocumentBaseTransitionV2Methods;
use dash_sdk::dpp::state_transition::batch_transition::BatchTransition;
use dash_sdk::dpp::state_transition::split_form::StateTransitionForm;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::SdkBuilder;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use js_sys::{Array, Object, Reflect};
use wasm_bindgen_test::wasm_bindgen_test;

const OWNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const RECIPIENT: Identifier = Identifier::new([4; 32]);
const SECRET: [u8; 32] = [43; 32];
const PRICE: u64 = 9_007_199_254_740_993;

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = Object::new();
    for (key, value) in fields {
        Reflect::set(&object, &(*key).into(), value).unwrap();
    }
    object.into()
}

fn item(kind: &str, entropy: Option<[u8; 32]>) -> JsValue {
    let doc = DocumentWasm::new(
        DocumentV0 {
            id: Identifier::new([5; 32]),
            owner_id: OWNER,
            revision: Some(2),
            ..Default::default()
        }
        .into(),
        CONTRACT,
        "profile".into(),
        entropy,
    );
    object(&[("type", kind.into()), ("document", doc.into())])
}

fn options(item: JsValue) -> BatchOptionsJs {
    options_signed_with(item, KeyType::ECDSA_SECP256K1)
}

fn options_signed_with(item: JsValue, key_type: KeyType) -> BatchOptionsJs {
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 17,
        key_type,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        data: key_type
            .public_key_data_from_private_key_data(&SECRET, Network::Testnet)
            .unwrap()
            .into(),
        ..Default::default()
    }
    .into();
    let key = IdentityPublicKeyWasm::from(key);
    let mut signer = IdentitySignerWasm::default();
    signer.add_identity_key(&key, SECRET.to_vec()).unwrap();
    object(&[
        ("ownerId", IdentifierWasm::from(OWNER).into()),
        ("balance", u64::MAX.into()),
        ("identityKey", key.into()),
        ("signer", signer.into()),
        ("items", Array::of1(&item).into()),
    ])
    .unchecked_into()
}

/// An SDK at `version` that holds the contract of [`item`] and knows its next nonce.
async fn sdk_at(version: &'static PlatformVersion) -> WasmSdk {
    let mut contract = load_system_data_contract(SystemDataContract::Dashpay, version).unwrap();
    contract.set_id(CONTRACT);
    let context = WasmTrustedContext::for_testing(vec![]);
    context.add_known_contract(contract);
    let mut inner = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch((OWNER, CONTRACT), Some(IdentityContractNonceFetcher(5)))
        .await
        .unwrap();
    inner.mock().set_response_height(42);
    WasmSdk::new_for_testing(inner, Some(context))
}

/// What JavaScript looks a batch up by is the id of the bytes that are sent, or an error that
/// says where that id is. Which form is sent follows the protocol version, not the key.
#[wasm_bindgen_test]
async fn should_never_give_a_hash_of_the_batch_that_is_not_its_id() {
    for (protocol_version, key_type, form) in [
        (15, KeyType::ECDSA_SECP256K1, StateTransitionForm::Legacy),
        (16, KeyType::ECDSA_SECP256K1, StateTransitionForm::Split),
        (16, KeyType::ML_DSA_44, StateTransitionForm::Split),
    ] {
        let sdk = sdk_at(PlatformVersion::get(protocol_version).unwrap()).await;
        let intent = sdk
            .build_batch(options_signed_with(item("documentDelete", None), key_type))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "{key_type}: {:?}",
                    Reflect::get(&error, &"message".into()).unwrap()
                )
            });
        let attempts = intent.attempts().await.ok().unwrap();
        let sent = attempts.last().unwrap().as_ref();
        assert_eq!(sent.form(), form, "{protocol_version} {key_type}");

        let transition = intent.transition();
        match form {
            StateTransitionForm::Legacy => {
                assert_eq!(transition.get_hash(false).unwrap(), hex::encode(sent.id()));
            }
            StateTransitionForm::Split => {
                let error = transition.get_hash(false).unwrap_err();
                assert!(error.message().contains("intent.attempts()"), "{error}");
                // Nor does a call that sends its bytes, or waits for their hash, take it.
                let error = sdk
                    .wait_for_response(&transition, None)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(error.name(), "InvalidArgument");
                let error = sdk
                    .broadcast_state_transition(&transition, None)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(error.name(), "InvalidArgument");

                // Signed again by hand, it carries its signature inside.
                let mut transition = transition;
                let sent = transition
                    .sign_by_private_key(
                        &PrivateKey::from_byte_array(&SECRET, Network::Testnet)
                            .unwrap()
                            .into(),
                        Some(17),
                        JsValue::UNDEFINED,
                    )
                    .unwrap();
                assert_eq!(
                    transition.get_hash(false).unwrap(),
                    hex::encode(RawStateTransitionWasm::new(sent, None).id())
                );
            }
        }
    }
}

#[wasm_bindgen_test]
async fn should_build_signed_document_actions_from_js_options() {
    let sdk = sdk_at(PlatformVersion::latest()).await;

    // Each action goes through a separate build so the active count limit applies.
    for kind in [
        "documentCreate",
        "documentReplace",
        "documentDelete",
        "documentTransfer",
        "documentUpdatePrice",
        "documentPurchase",
    ] {
        let item = item(kind, Some([17; 32]));
        match kind {
            "documentTransfer" => {
                Reflect::set(
                    &item,
                    &"recipient".into(),
                    &IdentifierWasm::from(RECIPIENT).into(),
                )
                .unwrap();
            }
            "documentUpdatePrice" | "documentPurchase" => {
                Reflect::set(&item, &"price".into(), &PRICE.into()).unwrap();
            }
            "documentCreate" => {
                let agreement = DocumentActionFeeAgreementWasm::constructor(
                    object(&[("owner", 123u64.into())]).unchecked_into(),
                )
                .unwrap();
                Reflect::set(&item, &"actionFeeAgreement".into(), &agreement.into()).unwrap();
            }
            _ => {}
        }
        let intent = sdk
            .build_batch(options(item))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "{kind}: {:?}",
                    Reflect::get(&error, &"message".into()).unwrap()
                )
            });
        let transition: StateTransition = (&intent.transition()).into();
        let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
            panic!("expected a signed document batch")
        };
        assert_eq!(batch.owner_id, OWNER);
        assert!(!batch.signature.is_empty());
        let [BatchedTransition::Document(doc)] = batch.transitions.as_slice() else {
            panic!("expected one document action")
        };
        assert_eq!(doc.data_contract_id(), CONTRACT);
        assert_eq!(doc.document_type_name(), "profile");
        match (kind, doc) {
            ("documentCreate", DocumentTransition::Create(_)) => {
                assert_eq!(doc.entropy(), Some(vec![17; 32]));
                let agreement = doc.base().action_fee_agreement().unwrap();
                assert_eq!(DocumentActionFeeAgreementWasm::from(agreement).owner(), 123);
            }
            ("documentReplace", DocumentTransition::Replace(_))
            | ("documentDelete", DocumentTransition::Delete(_)) => {}
            ("documentTransfer", DocumentTransition::Transfer(transfer)) => {
                assert_eq!(transfer.recipient_owner_id(), RECIPIENT)
            }
            ("documentUpdatePrice", DocumentTransition::UpdatePrice(update)) => {
                assert_eq!(update.price(), PRICE)
            }
            ("documentPurchase", DocumentTransition::Purchase(purchase)) => {
                assert_eq!(purchase.price(), PRICE)
            }
            _ => panic!("wrong action for {kind}"),
        }
    }
}

#[wasm_bindgen_test]
async fn should_reject_missing_document_fields_before_contract_lookup() {
    let sdk = WasmSdk::new_for_testing(Sdk::new_mock(), None);
    for (kind, field) in [
        ("documentCreate", "entropy"),
        ("documentTransfer", "recipient"),
        ("documentPurchase", "price"),
        ("documentUpdatePrice", "price"),
    ] {
        let error = sdk
            .build_batch(options(item(kind, None)))
            .await
            .err()
            .expect("invalid input");
        assert_eq!(
            Reflect::get(&error, &"name".into()).unwrap(),
            "InvalidArgument"
        );
        let message = Reflect::get(&error, &"message".into())
            .unwrap()
            .as_string()
            .unwrap();
        assert!(message.contains(field), "{kind}: {message}");
    }
}
