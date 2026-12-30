//! The writes of a contract's fee shares, from real JavaScript options to the builder the Rust
//! SDK signs, and from what the SDK's wait returned to the JavaScript result. What lies between
//! the two, the broadcast and the wait, is tested on the host (`send_tests`).

use super::*;
use crate::context_provider::WasmTrustedContext;
use crate::state_transitions::batch::BatchOptionsJs;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
use dash_sdk::dpp::data_contract::config::fee_shares::{
    ContractFeeShareHolding, ContractFeeShareOffer,
};
use dash_sdk::dpp::data_contract::DataContract;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, ShareTransition,
};
use dash_sdk::dpp::state_transition::batch_transition::BatchTransition;
use dash_sdk::dpp::state_transition::proof_result::{
    BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey,
    StateTransitionProofGuarantee, StateValue, VerifiedBatchFinalState,
};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast::{
    StateBeforeBlock, StateBeforeBlockVerification, TypedWaitResult,
};
use dash_sdk::{Sdk, SdkBuilder};
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use js_sys::{Array, BigInt, Object, Reflect};
use secp256k1::{PublicKey, SecretKey};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::wasm_bindgen_test;
use wasm_dpp2::state_transitions::batch::share_transition::ShareTransitionWasm;

const SIGNER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OTHER: Identifier = Identifier::new([4; 32]);
/// Above what a JavaScript number holds exactly, so it shows a price that was rounded.
const LARGE_PRICE: u64 = 9_007_199_254_740_993;
/// The shares of the offers of these tests: few enough that all of them at [`LARGE_PRICE`]
/// cost no more credits than there are, which dpp requires of an offer.
const OFFERED: u32 = 1_000;
/// The nonce the network holds for the signer and the contract: the writes sign at the next.
const STORED_NONCE: u64 = 5;

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = Object::new();
    for (key, value) in fields {
        Reflect::set(&object, &(*key).into(), value).unwrap();
    }
    object.into()
}

fn get(target: &JsValue, key: &str) -> JsValue {
    Reflect::get(target, &key.into()).unwrap()
}

fn bigint(value: &JsValue) -> String {
    assert!(value.is_bigint(), "{value:?} is not a bigint");
    String::from(
        value
            .clone()
            .unchecked_into::<BigInt>()
            .to_string(10)
            .unwrap(),
    )
}

fn base58(value: &JsValue) -> String {
    let to_base58: js_sys::Function = get(value, "toBase58").unchecked_into();
    to_base58.call0(value).unwrap().as_string().unwrap()
}

fn id_of(identifier: Identifier) -> String {
    IdentifierWasm::from(identifier).to_base58()
}

fn key() -> (IdentityPublicKeyWasm, IdentitySignerWasm) {
    key_of(SecurityLevel::CRITICAL)
}

fn key_of(security_level: SecurityLevel) -> (IdentityPublicKeyWasm, IdentitySignerWasm) {
    let secret = [43; 32];
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 17,
        key_type: KeyType::ECDSA_SECP256K1,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
            .serialize()
            .to_vec()
            .into(),
        ..Default::default()
    }
    .into();
    let key = IdentityPublicKeyWasm::from(key);
    let mut signer = IdentitySignerWasm::default();
    signer.add_identity_key(&key, secret.to_vec()).unwrap();
    (key, signer)
}

/// The options of a write of the signer's: the contract, the key and the signer, then `own`.
fn options(own: &[(&str, JsValue)]) -> JsValue {
    let (key, signer) = key();
    let mut fields = vec![
        ("contractId", IdentifierWasm::from(CONTRACT).into()),
        ("identityKey", key.into()),
        ("signer", signer.into()),
    ];
    fields.extend(own.iter().cloned());
    object(&fields)
}

fn transfer_options(shares: u32) -> JsValue {
    options(&[
        ("senderId", IdentifierWasm::from(SIGNER).into()),
        ("recipientId", JsValue::from_str(&id_of(OTHER))),
        ("shares", shares.into()),
    ])
}

fn offer_options() -> JsValue {
    options(&[
        ("sellerId", IdentifierWasm::from(SIGNER).into()),
        ("shares", OFFERED.into()),
        ("pricePerShare", BigInt::from(LARGE_PRICE).into()),
    ])
}

fn withdrawal_options() -> JsValue {
    options(&[("sellerId", IdentifierWasm::from(SIGNER).into())])
}

fn purchase_options(total_agreed_price: Option<u64>) -> JsValue {
    let mut own = vec![
        ("buyerId", IdentifierWasm::from(SIGNER).into()),
        ("sellerId", IdentifierWasm::from(OTHER).into()),
        ("shares", 50_000.into()),
    ];
    if let Some(total) = total_agreed_price {
        own.push(("totalAgreedPrice", BigInt::from(total).into()));
    }
    options(&own)
}

/// A mock SDK at the latest protocol version, which answers the signer's nonce for the
/// contract.
async fn inner_sdk() -> Sdk {
    let mut inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(
            (SIGNER, CONTRACT),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    inner.mock().set_response_height(42);
    inner
}

/// The contract of the writes.
fn contract() -> DataContract {
    let mut contract =
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest()).unwrap();
    contract.set_id(CONTRACT);
    contract
}

/// The binding over `inner` and `context`, wired as a built SDK is: the context is the
/// contract cache of the binding and the context provider of the Rust SDK, which asks it for
/// the contract of a fee share item before it reserves a nonce.
fn binding(inner: Sdk, context: WasmTrustedContext) -> WasmSdk {
    inner.set_context_provider(context.clone()).unwrap();
    WasmSdk::new_for_testing(inner, Some(context))
}

/// The binding over `inner`, with the contract of the writes in its contract cache.
fn sdk_over(inner: Sdk) -> WasmSdk {
    let context = WasmTrustedContext::for_testing(vec![]);
    context.add_known_contract(contract());
    binding(inner, context)
}

fn holding(shares: u32) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        // Above 64 bits.
        settled_index: u128::from(u64::MAX) + 1,
        unclaimed: 7,
    }
}

fn purchase_state() -> ContractFeeSharePurchaseState {
    ContractFeeSharePurchaseState {
        contract_id: CONTRACT,
        buyer_id: SIGNER,
        buyer_holding: Some(holding(50_000)),
        buyer_balance: 40_000_000,
        seller_id: OTHER,
        seller_holding: None,
        seller_offer: None,
        seller_balance: Some(LARGE_PRICE),
    }
}

fn error_of(result: Result<StateTransitionWaitResultWasm, WasmSdkError>) -> WasmSdkError {
    match result {
        Ok(_) => panic!("expected the write to fail"),
        Err(error) => error,
    }
}

/// Each binding hands the Rust SDK's builder exactly what its options say: the item dpp
/// builds of them, signed by the identity the options name.
#[wasm_bindgen_test]
fn should_build_each_write_as_its_options_say() {
    let (write, builder) = transfer_from_options(&transfer_options(100_000)).unwrap();
    assert_eq!(write.contract_id, CONTRACT);
    assert_eq!(builder.owner_id(), SIGNER);
    assert_eq!(
        builder.item(9),
        ShareTransition::new_transfer(CONTRACT, 9, OTHER, 100_000)
    );

    let (_, builder) = offer_from_options(&offer_options()).unwrap();
    assert_eq!(builder.owner_id(), SIGNER);
    assert_eq!(
        builder.item(9),
        ShareTransition::new_set_price(
            CONTRACT,
            9,
            Some(ContractFeeShareOffer {
                shares: OFFERED,
                price_per_share: LARGE_PRICE,
            })
        )
    );

    let (_, builder) = withdrawal_from_options(&withdrawal_options()).unwrap();
    assert_eq!(builder.owner_id(), SIGNER);
    assert_eq!(
        builder.item(9),
        ShareTransition::new_set_price(CONTRACT, 9, None)
    );

    let (_, builder) = purchase_from_options(&purchase_options(Some(LARGE_PRICE))).unwrap();
    assert_eq!(builder.owner_id(), SIGNER);
    assert_eq!(
        builder.item(9),
        ShareTransition::new_purchase(CONTRACT, 9, OTHER, 50_000, LARGE_PRICE)
    );
}

/// The settings of a write reach the builder, and a user fee increase with them: it travels
/// in the settings in JavaScript and on the builder in Rust.
#[wasm_bindgen_test]
async fn should_send_a_write_with_the_settings_and_the_fee_increase_its_options_carry() {
    let options = transfer_options(100_000);
    Reflect::set(
        &options,
        &"settings".into(),
        &object(&[("userFeeIncrease", 3.into())]),
    )
    .unwrap();
    let (write, builder) = transfer_from_options(&options).unwrap();
    assert_eq!(
        builder.settings().and_then(|s| s.user_fee_increase),
        Some(3)
    );

    let signed = builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .unwrap();
    let StateTransition::Batch(BatchTransition::V1(batch)) = signed else {
        panic!("expected a batch")
    };
    assert_eq!(batch.user_fee_increase, 3);
}

/// The options a transition is created with reach the signing: the Rust SDK's builder signs
/// with its own creation options, not with the ones its settings carry, so the binding hands
/// them to both. A fee share item takes a CRITICAL key: one of a lower level signs only for a
/// caller whose settings allow any level.
#[wasm_bindgen_test]
async fn should_sign_a_write_with_the_creation_options_its_settings_carry() {
    let (high_key, signer) = key_of(SecurityLevel::HIGH);
    let options_with = |settings: Option<JsValue>| {
        let options = transfer_options(100_000);
        Reflect::set(&options, &"identityKey".into(), &high_key.clone().into()).unwrap();
        Reflect::set(&options, &"signer".into(), &signer.clone().into()).unwrap();
        if let Some(settings) = settings {
            Reflect::set(&options, &"settings".into(), &settings).unwrap();
        }
        options
    };

    // Without the option the key is refused where the transition is signed.
    let (write, builder) = transfer_from_options(&options_with(None)).unwrap();
    builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .expect_err("expected a HIGH key to be refused for a fee share item");

    let allowing = object(&[(
        "stateTransitionCreationOptions",
        object(&[("allowSigningWithAnySecurityLevel", true.into())]),
    )]);
    let (write, builder) = transfer_from_options(&options_with(Some(allowing))).unwrap();
    let signed = builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .unwrap_or_else(|error| panic!("expected the option to reach the signing: {error}"));
    let StateTransition::Batch(BatchTransition::V1(batch)) = signed else {
        panic!("expected a batch")
    };
    assert!(!batch.signature.is_empty());
    assert_eq!(batch.signature_public_key_id, 17);

    // The same for the other three writes: each reads its settings through the same lines.
    let allowing = || {
        object(&[(
            "stateTransitionCreationOptions",
            object(&[("allowSigningWithAnySecurityLevel", true.into())]),
        )])
    };
    let with_settings = |options: JsValue| {
        Reflect::set(&options, &"identityKey".into(), &high_key.clone().into()).unwrap();
        Reflect::set(&options, &"signer".into(), &signer.clone().into()).unwrap();
        Reflect::set(&options, &"settings".into(), &allowing()).unwrap();
        options
    };
    let (write, builder) = offer_from_options(&with_settings(offer_options())).unwrap();
    builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .unwrap_or_else(|error| panic!("offer: {error}"));
    let (write, builder) = withdrawal_from_options(&with_settings(withdrawal_options())).unwrap();
    builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .unwrap_or_else(|error| panic!("withdrawal: {error}"));
    let (write, builder) =
        purchase_from_options(&with_settings(purchase_options(Some(LARGE_PRICE)))).unwrap();
    builder
        .sign(
            &sdk_over(inner_sdk().await),
            &write.identity_key,
            &write.signer,
        )
        .await
        .unwrap_or_else(|error| panic!("purchase: {error}"));
}

/// Options that miss a field are the caller's mistake, refused before anything is fetched:
/// the mock network has no answer to give, so a request would fail in another way. The
/// total of a purchase is among them: no default and nothing read from the network fills
/// it in.
#[wasm_bindgen_test]
async fn should_refuse_options_that_miss_a_field_before_asking_the_network() {
    let sdk = WasmSdk::new_for_testing(Sdk::new_mock(), None);
    let without = |options: JsValue, field: &str| {
        Reflect::delete_property(options.unchecked_ref(), &field.into()).unwrap();
        options
    };

    for field in [
        "contractId",
        "identityKey",
        "signer",
        "senderId",
        "recipientId",
        "shares",
    ] {
        let error = error_of(
            sdk.contract_transfer_fee_shares(without(transfer_options(1), field).unchecked_into())
                .await,
        );
        assert_eq!(
            error.name(),
            "InvalidArgument",
            "{field}: {}",
            error.message()
        );
        assert!(error.message().contains(field), "{}", error.message());
        assert!(!error.is_result_unconfirmed());
    }
    for field in ["sellerId", "shares", "pricePerShare"] {
        let error = error_of(
            sdk.contract_offer_fee_shares(without(offer_options(), field).unchecked_into())
                .await,
        );
        assert_eq!(
            error.name(),
            "InvalidArgument",
            "{field}: {}",
            error.message()
        );
    }
    let error = error_of(
        sdk.contract_withdraw_fee_share_offer(
            without(withdrawal_options(), "sellerId").unchecked_into(),
        )
        .await,
    );
    assert_eq!(error.name(), "InvalidArgument", "{}", error.message());

    let error = error_of(
        sdk.contract_purchase_fee_shares(purchase_options(None).unchecked_into())
            .await,
    );
    assert_eq!(error.name(), "InvalidArgument", "{}", error.message());
    assert!(
        error.message().contains("totalAgreedPrice"),
        "{}",
        error.message()
    );
    for field in ["buyerId", "sellerId", "shares"] {
        let error = error_of(
            sdk.contract_purchase_fee_shares(
                without(purchase_options(Some(1)), field).unchecked_into(),
            )
            .await,
        );
        assert_eq!(
            error.name(),
            "InvalidArgument",
            "{field}: {}",
            error.message()
        );
    }
    let error = error_of(
        sdk.contract_transfer_fee_shares(JsValue::UNDEFINED.unchecked_into())
            .await,
    );
    assert_eq!(error.name(), "InvalidArgument", "{}", error.message());
    assert!(!error.is_result_unconfirmed());
}

/// No rule of dpp's is copied here. An item dpp refuses is refused by the Rust SDK, with
/// dpp's own consensus error, before a nonce is taken: the mock network of this test answers
/// no nonce, so a write that asked for one would fail in another way. Nothing was sent, and
/// the error says so.
#[wasm_bindgen_test]
async fn should_give_the_refusal_of_dpp_for_an_item_it_refuses_and_send_nothing() {
    let inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let sdk = sdk_over(inner);

    // No shares: `InvalidFeeShareAmountError`.
    let error = error_of(
        sdk.contract_transfer_fee_shares(transfer_options(0).unchecked_into())
            .await,
    );
    assert_eq!(error.code(), 10907, "{}", error.message());
    assert!(!error.is_result_unconfirmed());

    // To oneself: `FeeShareTransferToOurselfError`.
    let to_oneself = transfer_options(1);
    Reflect::set(
        &to_oneself,
        &"recipientId".into(),
        &IdentifierWasm::from(SIGNER).into(),
    )
    .unwrap();
    let error = error_of(
        sdk.contract_transfer_fee_shares(to_oneself.unchecked_into())
            .await,
    );
    assert_eq!(error.code(), 10908, "{}", error.message());
    assert!(!error.is_result_unconfirmed());
}

/// What the wait of a write established travels with its state: a receipt with code 0 in the
/// proved block makes the execution proved, whatever the proof's own guarantee, and the state
/// before the block names the same keys one block earlier, as the kinds a batch's keys have.
#[wasm_bindgen_test]
fn should_return_the_receipt_and_the_state_before_the_block_with_the_state() {
    let before = VerifiedBatchFinalState {
        items: vec![BatchItemResult {
            item_index: 0,
            kind: BatchItemKind::SharePurchase,
            entries: vec![
                StateEntry {
                    key: StateKey::FeeShareHolding {
                        contract_id: CONTRACT,
                        identity_id: SIGNER,
                    },
                    state: EntryState::Absent,
                },
                StateEntry {
                    key: StateKey::FeeShareHolding {
                        contract_id: CONTRACT,
                        identity_id: OTHER,
                    },
                    state: EntryState::Value(StateValue::FeeShareHolding(holding(50_000))),
                },
                StateEntry {
                    key: StateKey::FeeShareOffer {
                        contract_id: CONTRACT,
                        identity_id: OTHER,
                    },
                    state: EntryState::Value(StateValue::FeeShareOffer(ContractFeeShareOffer {
                        shares: 50_000,
                        price_per_share: LARGE_PRICE,
                    })),
                },
            ],
        }],
        batch_entries: vec![],
    };
    let waited = TypedWaitResult {
        value: purchase_state(),
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: Some(40_000_000),
        metadata: ResponseMetadata {
            height: 42,
            ..Default::default()
        },
        receipt: Some(VerifiedTransactionReceipt {
            block_height: 42,
            code: 0,
            gas_used: 362,
        }),
        state_before_block: StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedBatchFinalState(before),
            owner_balance: Some(90_000_000),
            metadata: ResponseMetadata {
                height: 41,
                ..Default::default()
            },
            proof: Proof::default(),
        })),
    };

    let result = StateTransitionWaitResultWasm::from_typed(
        waited,
        StateTransitionProofResult::VerifiedContractFeeSharePurchase,
    )
    .unwrap();

    assert!(result.execution_proved);
    assert_eq!(result.receipt.map(|receipt| receipt.code), Some(0));
    assert_eq!(result.owner_balance, Some(40_000_000));
    let js = JsValue::from(result);
    assert_eq!(get(&js, "guarantee"), "AffectedState");
    assert_eq!(
        get(&get(&js, "result"), "__type").as_string().as_deref(),
        Some("VerifiedContractFeeSharePurchase")
    );

    let before = get(&get(&js, "stateBeforeBlock"), "verified");
    assert_eq!(bigint(&get(&before, "ownerBalance")), "90000000");
    let items = Array::from(&get(&get(&before, "result"), "items"));
    assert_eq!(items.length(), 1);
    let item = items.get(0);
    assert_eq!(get(&get(&item, "kind"), "type"), "sharePurchase");
    let entries = Array::from(&get(&item, "entries"));
    assert_eq!(entries.length(), 3);

    let buyer = entries.get(0);
    assert_eq!(get(&get(&buyer, "key"), "type"), "feeShareHolding");
    assert_eq!(
        base58(&get(&get(&buyer, "key"), "contractId")),
        id_of(CONTRACT)
    );
    assert_eq!(
        base58(&get(&get(&buyer, "key"), "identityId")),
        id_of(SIGNER)
    );
    assert_eq!(get(&get(&buyer, "state"), "type"), "absent");

    let seller = entries.get(1);
    assert_eq!(
        base58(&get(&get(&seller, "key"), "identityId")),
        id_of(OTHER)
    );
    let value = get(&get(&seller, "state"), "value");
    assert_eq!(get(&value, "type"), "feeShareHolding");
    let held = get(&value, "feeShareHolding");
    assert_eq!(get(&held, "shares").as_f64(), Some(50_000.0));
    assert_eq!(bigint(&get(&held, "settledIndex")), "18446744073709551616");
    assert_eq!(bigint(&get(&held, "unclaimed")), "7");
    assert!(get(&value, "feeShareOffer").is_undefined());

    let offer = entries.get(2);
    assert_eq!(get(&get(&offer, "key"), "type"), "feeShareOffer");
    let value = get(&get(&offer, "state"), "value");
    assert_eq!(get(&value, "type"), "feeShareOffer");
    let offered = get(&value, "feeShareOffer");
    assert_eq!(get(&offered, "shares").as_f64(), Some(50_000.0));
    assert_eq!(bigint(&get(&offered, "pricePerShare")), "9007199254740993");
    assert!(get(&value, "feeShareHolding").is_undefined());
}

/// A fee share transition is an item of a batch of several, as a token transition is: the
/// builder numbers the items it is given at nonce 0, in wire order. Their contract is in the
/// contract cache, and the network of this test has no contract to give: it is not fetched
/// again.
#[wasm_bindgen_test]
async fn should_take_fee_share_transitions_as_items_of_a_batch() {
    let (key, signer) = key();
    let item = |transition: ShareTransition| {
        object(&[
            ("type", "share".into()),
            ("transition", ShareTransitionWasm::from(transition).into()),
        ])
    };
    let options: BatchOptionsJs = object(&[
        ("ownerId", IdentifierWasm::from(SIGNER).into()),
        ("balance", u64::MAX.into()),
        ("identityKey", key.into()),
        ("signer", signer.into()),
        (
            "items",
            Array::of2(
                &item(ShareTransition::new_set_price(
                    CONTRACT,
                    0,
                    Some(ContractFeeShareOffer {
                        shares: OFFERED,
                        price_per_share: LARGE_PRICE,
                    }),
                )),
                &item(ShareTransition::new_transfer(CONTRACT, 0, OTHER, 100_000)),
            )
            .into(),
        ),
    ])
    .unchecked_into();

    let intent = sdk_over(inner_sdk().await)
        .build_batch(options)
        .await
        .unwrap_or_else(|error| panic!("{:?}", get(&error, "message")));

    let transition: StateTransition = (&intent.transition()).into();
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        panic!("expected a signed batch")
    };
    assert_eq!(batch.owner_id, SIGNER);
    assert!(!batch.signature.is_empty());
    assert_eq!(
        batch.transitions,
        vec![
            BatchedTransition::Share(ShareTransition::new_set_price(
                CONTRACT,
                STORED_NONCE + 1,
                Some(ContractFeeShareOffer {
                    shares: OFFERED,
                    price_per_share: LARGE_PRICE,
                }),
            )),
            BatchedTransition::Share(ShareTransition::new_transfer(
                CONTRACT,
                STORED_NONCE + 2,
                OTHER,
                100_000
            )),
        ]
    );
}

/// A batch with a fee share item of a contract that does not exist is refused before it is
/// signed. The rule is the Rust SDK's, in `BatchBuilder::build`, which `buildBatch` goes
/// through: it resolves the contract of every fee share item before a nonce is reserved. The
/// network of this test answers that the contract does not exist, and answers no nonce: a
/// batch that went on to reserve one would fail in another way.
#[wasm_bindgen_test]
async fn should_refuse_a_batch_with_a_fee_share_item_of_a_missing_contract_before_signing() {
    let (key, signer) = key();
    let mut inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(CONTRACT, None as Option<DataContract>)
        .await
        .unwrap();
    let sdk = binding(inner, WasmTrustedContext::for_testing(vec![]));
    let options: BatchOptionsJs = object(&[
        ("ownerId", IdentifierWasm::from(SIGNER).into()),
        ("balance", u64::MAX.into()),
        ("identityKey", key.into()),
        ("signer", signer.into()),
        (
            "items",
            Array::of1(&object(&[
                ("type", "share".into()),
                (
                    "transition",
                    ShareTransitionWasm::from(ShareTransition::new_transfer(
                        CONTRACT, 0, OTHER, 100_000,
                    ))
                    .into(),
                ),
            ]))
            .into(),
        ),
    ])
    .unchecked_into();

    let error = match sdk.build_batch(options).await {
        Ok(_) => panic!("expected the batch to be refused"),
        Err(error) => error,
    };

    // The Rust SDK's missing dependency, which names the contract.
    let message = get(&error, "message").as_string().unwrap_or_default();
    assert!(message.contains("data contract not found"), "{message}");
    assert!(sdk.get_cached_contract(&CONTRACT).is_none());
}
