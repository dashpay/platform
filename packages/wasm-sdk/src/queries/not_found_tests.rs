//! A lookup that finds nothing answers `undefined`, as its declared type says, whether or not the
//! caller asks for the proof.

use crate::context_provider::WasmTrustedContext;
use crate::queries::document::DocumentsQueryJs;
use crate::queries::utils::documents_map;
use crate::sdk::WasmSdk;
use dash_sdk::dpp::balances::total_single_token_balance::TotalSingleTokenBalance;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::platform::identity_keys_remaining_budgets::{
    IdentityKeysRemainingBudgets, IdentityKeysRemainingBudgetsQuery,
};
use dash_sdk::platform::types::identity::PublicKeyHash;
use dash_sdk::platform::{DocumentQuery, Identifier, Identity};
use dash_sdk::Sdk;
use drive_proof_verifier::types::{
    Documents, IdentityBalance, IdentityBalanceAndRevision, IdentityBalances,
    IdentityContractNonceFetcher, IdentityNonceFetcher, MostRecentShieldedAnchor, NoParamQuery,
    ShieldedPoolState,
};
use js_sys::{Array, Map, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_test::wasm_bindgen_test;
use wasm_dpp2::identifier::IdentifierWasm;

const ID: Identifier = Identifier::new([7; 32]);
const CONTRACT: Identifier = Identifier::new([8; 32]);

/// An SDK whose network answers that it holds no `$kind` for `$query`.
macro_rules! sdk_without {
    ($kind:ty, $query:expr) => {{
        let mut sdk = Sdk::new_mock();
        sdk.mock()
            .expect_fetch::<$kind, _>($query, None)
            .await
            .expect("the answer is registered");
        WasmSdk::new_for_testing(sdk, None)
    }};
}

/// `id` as the bytes JavaScript passes, for any parameter that takes an identifier.
fn js_id<T: JsCast>(id: Identifier) -> T {
    JsValue::from(Uint8Array::from(id.as_slice())).unchecked_into()
}

fn js_ids<T: JsCast>(id: Identifier) -> T {
    JsValue::from(Array::of1(&js_id(id))).unchecked_into()
}

/// The one entry of `map` is there, under `key`, and holds `undefined`.
fn assert_only_entry_is_undefined(map: &Map, key: &JsValue) {
    assert_eq!(map.size(), 1);
    assert!(map.has(key), "the entry asked for is in the map");
    assert!(map.get(key).is_undefined());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_an_identity_that_does_not_exist() {
    let sdk = sdk_without!(Identity, ID);
    assert!(sdk.get_identity(js_id(ID)).await.unwrap().is_none());
    let response = sdk.get_identity_with_proof_info(js_id(ID)).await.unwrap();
    assert!(response.data().is_undefined());
    // JSON has no `undefined`: the field stays, as `null`.
    let json = response.to_json().unwrap();
    assert!(Reflect::get(&json, &"data".into()).unwrap().is_null());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_a_public_key_hash_of_no_identity() {
    let hash = [5; 20];
    let js_hash = || JsValue::from(Uint8Array::from(hash.as_slice())).unchecked_into();
    let sdk = sdk_without!(Identity, PublicKeyHash(hash));
    let found = sdk.get_identity_by_public_key_hash(js_hash()).await;
    assert!(found.unwrap().is_none());
    let response = sdk
        .get_identity_by_public_key_hash_with_proof_info(js_hash())
        .await
        .unwrap();
    assert!(response.data().is_undefined());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_the_nonces_of_an_identity_that_does_not_exist() {
    let sdk = sdk_without!(IdentityNonceFetcher, ID);
    assert!(sdk.get_identity_nonce(js_id(ID)).await.unwrap().is_none());
    let response = sdk.get_identity_nonce_with_proof_info(js_id(ID)).await;
    assert!(response.unwrap().data().is_undefined());

    let sdk = sdk_without!(IdentityContractNonceFetcher, (ID, CONTRACT));
    let nonce = sdk
        .get_identity_contract_nonce(js_id(ID), js_id(CONTRACT))
        .await;
    assert!(nonce.unwrap().is_none());
    let response = sdk
        .get_identity_contract_nonce_with_proof_info(js_id(ID), js_id(CONTRACT))
        .await;
    assert!(response.unwrap().data().is_undefined());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_the_balance_of_an_identity_that_does_not_exist() {
    let sdk = sdk_without!(IdentityBalance, ID);
    assert!(sdk.get_identity_balance(js_id(ID)).await.unwrap().is_none());
    let response = sdk.get_identity_balance_with_proof_info(js_id(ID)).await;
    assert!(response.unwrap().data().is_undefined());

    let sdk = sdk_without!(IdentityBalanceAndRevision, ID);
    let balance = sdk.get_identity_balance_and_revision(js_id(ID)).await;
    assert!(balance.unwrap().is_none());
    let response = sdk
        .get_identity_balance_and_revision_with_proof_info(js_id(ID))
        .await;
    assert!(response.unwrap().data().is_undefined());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_each_identity_without_a_balance() {
    let mut sdk = Sdk::new_mock();
    let answer: IdentityBalances = [(ID, None)].into_iter().collect();
    sdk.mock()
        .expect_fetch_many::<_, IdentityBalance, _, _>(vec![ID], Some(answer))
        .await
        .expect("the answer is registered");
    let sdk = WasmSdk::new_for_testing(sdk, None);
    let key = IdentifierWasm::from(ID).to_base58().into();

    let balances = sdk.get_identities_balances(js_ids(ID)).await.unwrap();
    assert_only_entry_is_undefined(&balances, &key);
    let response = sdk
        .get_identities_balances_with_proof_info(js_ids(ID))
        .await
        .unwrap();
    assert_only_entry_is_undefined(&response.data().unchecked_into(), &key);
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_each_key_without_a_budget() {
    let query = IdentityKeysRemainingBudgetsQuery {
        identity_id: ID,
        key_ids: vec![3],
    };
    let sdk = sdk_without!(IdentityKeysRemainingBudgets, query);
    let key = JsValue::from(3);
    let key_ids = || Array::of1(&key);

    let budgets = sdk
        .get_identity_keys_remaining_budgets(js_id(ID), key_ids())
        .await
        .unwrap();
    assert_only_entry_is_undefined(&budgets, &key);
    let response = sdk
        .get_identity_keys_remaining_budgets_with_proof_info(js_id(ID), key_ids())
        .await
        .unwrap();
    assert_only_entry_is_undefined(&response.data().unchecked_into(), &key);
}

/// Every query that lists documents builds its map here.
#[wasm_bindgen_test]
fn should_answer_undefined_for_each_document_that_does_not_exist() {
    let documents: Documents = [(ID, None)].into_iter().collect();
    let key = IdentifierWasm::from(ID).to_base58().into();
    assert_only_entry_is_undefined(&documents_map(documents, CONTRACT, "domain"), &key);
}

/// An SDK that holds the DPNS contract and whose network proves that the document `ID` a query of
/// its domains lists does not exist, with that query as JavaScript passes it.
async fn sdk_listing_a_missing_document() -> (WasmSdk, DocumentsQueryJs) {
    let mut sdk = Sdk::new_mock();
    let dpns = load_system_data_contract(SystemDataContract::DPNS, sdk.version()).unwrap();
    let js_query = Object::new();
    let contract_id: JsValue = js_id(dpns.id());
    Reflect::set(&js_query, &"dataContractId".into(), &contract_id).unwrap();
    Reflect::set(&js_query, &"documentTypeName".into(), &"domain".into()).unwrap();
    let context = WasmTrustedContext::for_testing(vec![]);
    context.add_known_contract(dpns.clone());
    let query = DocumentQuery::new(dpns, "domain").unwrap().with_limit(100);
    let answer: Documents = [(ID, None)].into_iter().collect();
    sdk.mock()
        .expect_fetch_many::<_, Document, _, _>(query, Some(answer))
        .await
        .expect("the answer is registered");
    (
        WasmSdk::new_for_testing(sdk, Some(context)),
        JsValue::from(js_query).unchecked_into(),
    )
}

#[wasm_bindgen_test]
async fn should_answer_undefined_from_get_documents() {
    let (sdk, query) = sdk_listing_a_missing_document().await;
    let documents = Box::pin(sdk.get_documents(query)).await.unwrap();
    let key = IdentifierWasm::from(ID).to_base58().into();
    assert_only_entry_is_undefined(&documents, &key);
}

#[wasm_bindgen_test]
async fn should_answer_undefined_from_get_documents_with_proof_info() {
    let (sdk, query) = sdk_listing_a_missing_document().await;
    let response = Box::pin(sdk.get_documents_with_proof_info(query))
        .await
        .unwrap();
    let key = IdentifierWasm::from(ID).to_base58().into();
    assert_only_entry_is_undefined(&response.data().unchecked_into(), &key);
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_the_supply_of_a_token_that_does_not_exist() {
    let sdk = sdk_without!(TotalSingleTokenBalance, ID);
    let supply = sdk.get_token_total_supply(js_id(ID)).await;
    assert!(supply.unwrap().is_none());
    let response = sdk.get_token_total_supply_with_proof_info(js_id(ID)).await;
    assert!(response.unwrap().data().is_undefined());
}

#[wasm_bindgen_test]
async fn should_answer_undefined_for_a_shielded_pool_nobody_used() {
    let sdk = sdk_without!(ShieldedPoolState, NoParamQuery {});
    assert!(sdk.get_shielded_pool_state().await.unwrap().is_none());
    let response = sdk.get_shielded_pool_state_with_proof_info().await.unwrap();
    assert!(response.data().is_undefined());

    let sdk = sdk_without!(MostRecentShieldedAnchor, NoParamQuery {});
    let anchor = sdk.get_most_recent_shielded_anchor().await;
    assert!(anchor.unwrap().is_none());
    let response = sdk
        .get_most_recent_shielded_anchor_with_proof_info()
        .await
        .unwrap();
    assert!(response.data().is_undefined());
}
