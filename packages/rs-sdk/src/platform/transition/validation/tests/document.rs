use super::super::document::document_refusal;
use super::checks::{latest, sdk, skipped};
use super::contract::{contract, item, permissioned, proved, reads, OWNER};
use crate::platform::documents::transitions::{
    DocumentCreateTransitionBuilder, DocumentReplaceTransitionBuilder,
};
use crate::platform::transition::batch::{BatchBuilder, BatchError, BatchItem, DocumentAction};
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::sdk::put_test_support::PutFixture;
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::TokenConfiguration;
use dpp::document::{Document, DocumentV0};
use dpp::platform_value::{platform_value, Value};
use dpp::prelude::{CoreBlockHeight, DataContract, Identifier};
use dpp::state_transition::batch_transition::batched_transition::{
    document_base_transition::{v0::DocumentBaseTransitionV0, DocumentBaseTransition},
    document_create_transition::v0::DocumentCreateTransitionV0,
    document_replace_transition::v0::DocumentReplaceTransitionV0,
    document_transition::DocumentTransition,
    BatchedTransition,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::version::PlatformVersion;
use std::sync::atomic::Ordering;
use std::sync::Arc;

fn member(id: Identifier, name: &str, data: Value, replace: bool) -> BatchedTransition {
    let base = DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
        id: Identifier::new([1; 32]),
        identity_contract_nonce: 1,
        document_type_name: name.into(),
        data_contract_id: id,
    });
    let data = data.into_btree_string_map().unwrap();
    BatchedTransition::Document(if replace {
        DocumentTransition::Replace(
            DocumentReplaceTransitionV0 {
                base,
                data,
                revision: 2,
            }
            .into(),
        )
    } else {
        DocumentTransition::Create(
            DocumentCreateTransitionV0 {
                base,
                data,
                entropy: [1; 32],
                prefunded_voting_balance: None,
            }
            .into(),
        )
    })
}

fn batch(transitions: Vec<BatchedTransition>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: OWNER,
        transitions,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: Default::default(),
    }))
}

fn write(held: &DataContract, data: Value, replace: bool) -> StateTransition {
    batch(vec![member(held.id(), "item", data, replace)])
}

fn long_name() -> Value {
    platform_value!({"name":"abcdefghij"})
}

#[tokio::test]
async fn should_refuse_a_document_its_schema_refuses() {
    let held = contract(item(5));
    for data in [
        platform_value!({}),
        long_name(),
        platform_value!({"name":"good","unknown":1}),
    ] {
        for replace in [false, true] {
            let sdk = proved(&held, 10).await;
            let error = sdk
                .ensure_documents_valid(&write(&held, data.clone(), replace), Some(&held), None)
                .await
                .unwrap_err();
            assert!(error.consensus_error().is_some(), "{error:?}");
            assert_eq!(reads(&sdk, held.id()).await, 1);
        }
    }
}

async fn admits_longer_name(held_version: u32) {
    let mut held = contract(item(5));
    held.set_version(held_version);
    let mut fresh = contract(item(20));
    fresh.set_version(7);
    for replace in [false, true] {
        let sdk = proved(&fresh, 10).await;
        let transition = write(&held, long_name(), replace);
        assert!(document_refusal(&transition, &held, sdk.version()).is_some());
        sdk.ensure_documents_valid(&transition, Some(&held), None)
            .await
            .unwrap();
        assert_eq!(reads(&sdk, held.id()).await, 1);
    }
}

#[tokio::test]
async fn should_accept_a_document_only_the_newer_contract_admits() {
    admits_longer_name(6).await;
}

#[tokio::test]
async fn should_accept_a_document_when_the_held_types_were_changed_locally() {
    admits_longer_name(7).await;
}

#[tokio::test]
async fn should_not_judge_a_document_whose_type_the_current_contract_lacks() {
    let held = contract(item(5));
    let mut fresh = contract(item(20));
    let ty = fresh.document_types_mut().remove("item").unwrap();
    fresh.document_types_mut().insert("other".into(), ty);
    let sdk = proved(&fresh, 10).await;
    sdk.ensure_documents_valid(&write(&held, long_name(), false), Some(&held), None)
        .await
        .unwrap();
    assert_eq!(reads(&sdk, held.id()).await, 1);
}

#[tokio::test]
async fn should_not_refuse_when_the_contract_cannot_be_read() {
    let held = contract(item(5));
    let mut unknown = proved(&held, 10).await;
    unknown.mock().set_response_protocol_version(u32::MAX);
    for sdk in [sdk(latest(), latest()), proved(&held, 11).await, unknown] {
        sdk.ensure_documents_valid(
            &write(&held, long_name(), false),
            Some(&held),
            PutFixture::settings(),
        )
        .await
        .unwrap();
        assert_eq!(reads(&sdk, held.id()).await, 1);
    }
}

fn generated(wrong: bool) {
    let version = PlatformVersion::latest();
    let dpns = load_system_data_contract(SystemDataContract::DPNS, version).unwrap();
    let mut domain = platform_value!({
        "label":"Bob","parentDomainName":"dash","records":{"identity":Value::Identifier(OWNER.to_buffer())},
        "subdomainRules":{"allowSubdomains":false}
    });
    let tokens = contract(platform_value!({
        "type":"object","properties":{
            "tokenId":{"type":"identifier","position":0},
            "decimals":{"type":"integer","minimum":0,"maximum":255,"position":1,
                "generatedFrom":{"function":"sys.tokens.decimals","params":["tokenId"]}}
        },
        "required":["tokenId","decimals"],"additionalProperties":false
    }));
    let mut token = platform_value!({"tokenId":Value::Identifier(OWNER.to_buffer())});
    if wrong {
        domain
            .set_value("normalizedLabel", Value::Text("different".into()))
            .unwrap();
        token.set_value("decimals", Value::U16(256)).unwrap();
    }
    for (held, name, data) in [(&dpns, "domain", domain), (&tokens, "item", token)] {
        let st = batch(vec![member(held.id(), name, data, false)]);
        let refusal = document_refusal(&st, held, version);
        assert_eq!(refusal.is_some(), wrong, "{name}: {refusal:?}");
    }
}

#[test]
fn should_accept_a_document_leaving_out_a_generated_property() {
    generated(false)
}

#[test]
fn should_refuse_a_wrong_generated_property() {
    generated(true)
}

#[test]
fn should_leave_rules_on_unknown_values_to_the_network() {
    let held = contract(platform_value!({
        "type":"object","properties":{"price":{"type":"integer","position":0}},
        "required":["price","$createdAt"],"additionalProperties":false,
        "propertyConstraints":{
            "afterCreation":{"greaterThan":["price","$createdAt"]},
            "nondecreasing":{"greaterThanOrEqual":["price",{"ifAbsent":["$old.price",10]}]}
        }
    }));
    for replace in [true, false] {
        let st = write(&held, platform_value!({"price":1}), replace);
        assert_eq!(
            document_refusal(&st, &held, PlatformVersion::latest()).is_none(),
            replace
        );
    }
}

#[test]
fn should_not_judge_a_replace_on_a_type_with_permissions() {
    let held = permissioned("$contractOwner");
    for replace in [true, false] {
        let st = write(&held, long_name(), replace);
        assert_eq!(
            document_refusal(&st, &held, PlatformVersion::latest()).is_none(),
            replace
        );
    }
}

#[tokio::test]
async fn should_add_no_request_for_a_valid_write() {
    let held = contract(item(20));
    let sdk = proved(&held, 10).await;
    sdk.ensure_documents_valid(&write(&held, long_name(), false), Some(&held), None)
        .await
        .unwrap();
    sdk.ensure_documents_valid(
        &write(&held, platform_value!({}), false),
        Some(&held),
        skipped(),
    )
    .await
    .unwrap();
    assert_eq!(reads(&sdk, held.id()).await, 0);
}

struct Held(Vec<Arc<DataContract>>);
impl ContextProvider for Held {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self.0.iter().find(|c| c.id() == *id).cloned())
    }
    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }
    fn get_quorum_public_key(
        &self,
        _: u32,
        _: [u8; 32],
        _: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        unreachable!()
    }
    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

#[tokio::test]
async fn should_read_each_contract_of_a_batch_at_most_once() {
    let mut sdk = sdk(latest(), latest());
    let ids = [Identifier::new([4; 32]), Identifier::new([5; 32])];
    let mut held = vec![];
    let mut members = vec![];
    for id in ids {
        let mut local = contract(item(5));
        local.set_id(id);
        held.push(Arc::new(local));
        let mut fresh = contract(item(20));
        fresh.set_id(id);
        sdk.mock().expect_fetch(id, Some(fresh)).await.unwrap();
        for replace in [false, true] {
            members.push(member(id, "item", long_name(), replace));
        }
    }
    sdk.set_context_provider(Held(held)).unwrap();
    sdk.ensure_documents_valid(&batch(members), None, None)
        .await
        .unwrap();
    for id in ids {
        assert_eq!(reads(&sdk, id).await, 1);
    }
}

#[tokio::test]
async fn should_confirm_document_refusals_before_reserving_a_nonce_or_signing() {
    let f = PutFixture::new().await;
    let held = Arc::new(contract(item(5)));
    let sdk = proved(&held, 10).await;
    sdk.set_context_provider(Held(vec![held.clone()])).unwrap();
    let version = sdk.version();
    let entropy = [9; 32];
    let doc: Document = DocumentV0 {
        id: Document::generate_document_id_v0(&held.id(), &OWNER, "item", &entropy),
        owner_id: OWNER,
        revision: Some(2),
        properties: long_name().into_btree_string_map().unwrap(),
        ..Default::default()
    }
    .into();
    let create =
        DocumentCreateTransitionBuilder::new(held.clone(), "item".into(), doc.clone(), entropy);
    let replace = DocumentReplaceTransitionBuilder::new(held.clone(), "item".into(), doc.clone());
    for result in [
        create.sign(&sdk, &f.key, &f.signer, version).await,
        replace.sign(&sdk, &f.key, &f.signer, version).await,
        prepare_document_state_transition(
            &doc,
            &sdk,
            held.document_type_cloned_for_name("item").unwrap(),
            None,
            f.key.clone(),
            None,
            &f.signer,
            None,
        )
        .await,
    ] {
        let error = result.unwrap_err();
        assert!(error.consensus_error().is_some(), "{error:?}");
    }
    let result = BatchBuilder::new(OWNER, u64::MAX)
        .with_item(BatchItem::Document {
            action: DocumentAction::Create { entropy },
            document: Box::new(doc),
            document_type: held.document_type_for_name("item").unwrap(),
            payment: None,
            options: Default::default(),
        })
        .build(&sdk, &f.key, &f.signer, None)
        .await;
    assert!(matches!(result, Err(BatchError::Refused(_))));
    assert_eq!(reads(&sdk, held.id()).await, 4);
    assert_eq!(f.signer.0.load(Ordering::SeqCst), 0);
}
