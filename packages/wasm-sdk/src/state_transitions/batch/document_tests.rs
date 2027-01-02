//! Exercise the exported builder with real JS options and a cached contract.
//! Only the contract nonce is fetched, through the mock transport.

use super::*;
use crate::context_provider::WasmTrustedContext;
use dash_sdk::dpp::dashcore::{Network, PrivateKey};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
use dash_sdk::dpp::document::{Document, DocumentV0};
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::{
    document_purchase_transition::v0::v0_methods::DocumentPurchaseTransitionV0Methods,
    document_transfer_transition::v0::v0_methods::DocumentTransferTransitionV0Methods,
    document_transition::{DocumentTransition, DocumentTransitionV0Methods},
    document_update_price_transition::v0::v0_methods::DocumentUpdatePriceTransitionV0Methods,
    BatchedTransition,
};
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v2::v2_methods::DocumentBaseTransitionV2Methods;
use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dash_sdk::dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dash_sdk::dpp::state_transition::batch_transition::BatchTransition;
use dash_sdk::dpp::state_transition::split_form::StateTransitionForm;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::dpp::tokens::calculate_token_id;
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

fn document_of(item: &JsValue) -> JsValue {
    Reflect::get(item, &"document".into()).unwrap()
}

fn id_of(document: &JsValue) -> Identifier {
    DocumentWasm::try_from(document).unwrap().id().into()
}

/// The id of the create signed at `position` of the batch.
fn signed_create_id(intent: &BatchIntentWasm, position: usize) -> Identifier {
    let StateTransition::Batch(batch) = (&intent.transition()).into() else {
        panic!("expected a signed batch")
    };
    match batch.transitions_iter().nth(position) {
        Some(BatchedTransitionRef::Document(create @ DocumentTransition::Create(_))) => {
            create.base().id()
        }
        _ => panic!("expected a document create at {position}"),
    }
}

fn token_item() -> JsValue {
    let transition = TokenTransitionWasm::from(TokenTransition::Mint(
        TokenMintTransitionV0 {
            base: TokenBaseTransitionV0 {
                identity_contract_nonce: 0,
                token_contract_position: 0,
                data_contract_id: CONTRACT,
                token_id: calculate_token_id(CONTRACT.as_bytes(), 0).into(),
                using_group_info: None,
            }
            .into(),
            issued_to_identity_id: Some(OWNER),
            amount: 100,
            public_note: None,
        }
        .into(),
    ));
    object(&[("type", "token".into()), ("transition", transition.into())])
}

/// A new document's id commits to the nonce the batch reserves, so building the
/// batch is where the caller's `Document` learns it.
#[wasm_bindgen_test]
async fn should_give_each_created_document_the_id_it_is_signed_with() {
    let version = PlatformVersion::latest();
    let sdk = sdk_at(version).await;
    let [first_entropy, second_entropy] = [[17; 32], [19; 32]];
    let first = item("documentCreate", Some(first_entropy));
    let second = item("documentCreate", Some(second_entropy));
    let replace = item("documentReplace", None);
    let batch_options = options(token_item());
    Reflect::set(
        &batch_options,
        &"items".into(),
        &Array::of4(&token_item(), &first, &replace, &second),
    )
    .unwrap();

    let intent = sdk
        .build_batch(batch_options)
        .await
        .unwrap_or_else(|error| panic!("{:?}", Reflect::get(&error, &"message".into()).unwrap()));

    let StateTransition::Batch(BatchTransition::V1(batch)) = (&intent.transition()).into() else {
        panic!("expected a signed batch")
    };
    for (position, item, entropy) in [(1, &first, first_entropy), (3, &second, second_entropy)] {
        let BatchedTransition::Document(create) = &batch.transitions[position] else {
            panic!("expected a document create")
        };
        let derived = Document::generate_document_id(
            &CONTRACT,
            &OWNER,
            "profile",
            &entropy,
            create.identity_contract_nonce(),
            version,
        )
        .unwrap();
        assert_eq!(create.base().id(), derived);
        assert_eq!(id_of(&document_of(item)), derived);
    }
    assert_eq!(id_of(&document_of(&replace)), Identifier::new([5; 32]));
}

/// The id goes to the `Document` the item was read from, whatever the caller does
/// with the item while the batch is built.
#[wasm_bindgen_test]
async fn should_give_the_id_to_the_document_the_batch_was_built_from() {
    let sdk = sdk_at(PlatformVersion::latest()).await;
    let create = item("documentCreate", Some([17; 32]));
    let built_from = document_of(&create);
    let replacement = document_of(&item("documentCreate", Some([19; 32])));

    let (intent, _) = futures::join!(sdk.build_batch(options(create.clone())), async {
        Reflect::set(&create, &"document".into(), &replacement).unwrap()
    });
    let signed_id = signed_create_id(&intent.unwrap(), 0);

    assert_ne!(signed_id, Identifier::new([5; 32]));
    assert_eq!(id_of(&built_from), signed_id);
    assert_eq!(id_of(&replacement), Identifier::new([5; 32]));
}

/// Protocol version 15 signs the batch in the legacy form, and takes one item.
#[wasm_bindgen_test]
async fn should_give_a_created_document_its_id_in_a_legacy_batch() {
    let sdk = sdk_at(PlatformVersion::get(15).unwrap()).await;
    let create = item("documentCreate", Some([17; 32]));
    let document = document_of(&create);

    let intent = sdk.build_batch(options(create)).await.unwrap();

    let attempts = intent.attempts().await.ok().unwrap();
    assert_eq!(
        attempts.last().unwrap().as_ref().form(),
        StateTransitionForm::Legacy
    );
    let signed_id = signed_create_id(&intent, 0);
    assert_ne!(signed_id, Identifier::new([5; 32]));
    assert_eq!(id_of(&document), signed_id);
}

#[wasm_bindgen_test]
async fn should_build_a_batch_whose_document_the_caller_freed_meanwhile() {
    let sdk = sdk_at(PlatformVersion::latest()).await;
    let create = item("documentCreate", Some([17; 32]));
    let document = document_of(&create);

    let (intent, _) = futures::join!(sdk.build_batch(options(create)), async {
        let free: js_sys::Function = Reflect::get(&document, &"free".into())
            .unwrap()
            .unchecked_into();
        free.call0(&document).unwrap()
    });

    assert!(intent.is_ok());
}

#[wasm_bindgen_test]
async fn should_leave_the_document_id_alone_when_the_build_is_refused() {
    let sdk = sdk_at(PlatformVersion::latest()).await;
    let create = item("documentCreate", Some([17; 32]));
    let batch_options = options(create.clone());
    Reflect::set(&batch_options, &"balance".into(), &1u64.into()).unwrap();

    assert!(sdk.build_batch(batch_options).await.is_err());
    assert_eq!(id_of(&document_of(&create)), Identifier::new([5; 32]));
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
