//! Ordinary references use the same index coverage rule as shared roles.

use super::*;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::typed_definition_tests::upgrade_to_16;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::platform_value::string_encoding::Encoding;
use dpp::tests::json_document::json_document_to_json_value;
use drive::drive::contract::paths::contract_root_path;
use drive::grovedb::Element;

fn join_requests() -> Value {
    let mut contract = json_document_to_json_value(
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup.json",
    )
    .expect("the lookup fixture");
    let mut requests = contract["documentSchemas"]["joinRequest"].take();
    requests["indices"][0]["properties"][1] = json!({ "submittedCharterId": "asc" });
    contract["documentSchemas"] = json!({ "joinRequest": requests });
    contract
}

fn requests_without_owner() -> Value {
    let mut requests = join_requests();
    requests["documentSchemas"]["joinRequest"]["indices"][0]["properties"][1] =
        json!({ "message": "asc" });
    requests
}

fn vote() -> Value {
    json_document_to_json_value(
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-foreign-valid.json",
    )
    .expect("the vote fixture")
}

const NO_INDEX: &str = "has no unique index over exactly ($ownerId, submittedCharterId)";

fn local_vote(requests: Value) -> Value {
    let mut contract = vote();
    let schemas = &mut contract["documentSchemas"];
    schemas["vote"]["properties"]["voterId"]["refersTo"]
        .as_object_mut()
        .expect("a reference")
        .remove("contractId");
    schemas["joinRequest"] = requests["documentSchemas"]["joinRequest"].clone();
    contract
}

async fn register_local(requests: Value, platform_version: &PlatformVersion) -> Outcome {
    let owner = owner_at(platform_version.protocol_version);
    register(&owner, local_vote(requests), 1, platform_version)
        .await
        .0
}

pub(super) async fn register(
    owner: &Owner,
    contract: Value,
    nonce: u64,
    platform_version: &PlatformVersion,
) -> (Outcome, Identifier) {
    let contract = DataContract::from_json(contract, false, platform_version).expect("a contract");
    let (transition, id) = create_at_nonce(owner, contract, nonce, platform_version).await;
    (
        process_create(owner, bytes_of(&transition), platform_version),
        id,
    )
}

async fn register_foreign(
    owner: &Owner,
    requests: Value,
    platform_version: &PlatformVersion,
) -> (Outcome, Identifier) {
    let (outcome, id) = register(owner, requests, 1, platform_version).await;
    assert_executed(&outcome, "the index without the owner");
    let mut contract = vote();
    contract["documentSchemas"]["vote"]["properties"]["voterId"]["refersTo"]["contractId"] =
        json!(id.to_string(Encoding::Base58));
    register(owner, contract, 2, platform_version).await
}

/// Reopen the actual bytes committed at protocol version 15, with full validation at
/// the latest version, then submit the same contract with its version incremented.
pub(super) async fn update_registered(owner: &Owner, id: Identifier) -> Outcome {
    let stored = owner
        .platform
        .drive
        .grove
        .get(
            &contract_root_path(id.as_bytes()),
            &[0],
            None,
            &PlatformVersion::get(15).unwrap().drive.grove_version,
        )
        .unwrap()
        .expect("the contract is stored");
    let Element::Item(bytes, _) = stored else {
        panic!("expected the stored contract bytes");
    };
    let mut contract = DataContract::reopen_untrusted(&bytes, PlatformVersion::latest())
        .expect("registration-only checks must not prevent reopening an older contract");
    assert_eq!(contract.id(), id);
    upgrade_to_16(&owner.platform);
    contract.increment_version();
    process_update(owner, contract, 2).await
}

#[tokio::test]
async fn should_reopen_a_local_lookup_registered_at_15_but_refuse_an_update() {
    let version = PlatformVersion::get(15).unwrap();
    let owner = owner_at(version.protocol_version);
    let (outcome, id) = register(&owner, local_vote(join_requests()), 1, version).await;
    assert_executed(&outcome, "the local lookup at protocol version 15");
    let update = update_registered(&owner, id).await;
    assert_paid_contract_structure_error(&update, "repeats property", 2);
    assert_structure_error_code(&update);
}

#[tokio::test]
async fn should_register_a_foreign_lookup_at_15_but_refuse_an_update() {
    let version = PlatformVersion::get(15).unwrap();
    let owner = owner_at(version.protocol_version);
    let (outcome, id) = register_foreign(&owner, join_requests(), version).await;
    assert_executed(&outcome, "the foreign lookup at protocol version 15");
    assert_invalid_foreign_lookup(update_registered(&owner, id).await);
}

#[tokio::test]
async fn should_refuse_a_local_lookup_when_the_index_omits_the_owner() {
    let outcome = register_local(requests_without_owner(), PlatformVersion::latest()).await;
    assert_paid_contract_structure_error_in_block(&outcome, NO_INDEX, 1);
}

#[tokio::test]
async fn should_refuse_a_repeated_index_beside_an_exact_local_lookup_index() {
    let mut requests = join_requests();
    requests["documentSchemas"]["joinRequest"]["indices"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "bySubmittedCharterAndOwner",
            "properties": [{ "submittedCharterId": "asc" }, { "$ownerId": "asc" }],
            "unique": true
        }));
    let outcome = register_local(requests, PlatformVersion::latest()).await;
    assert_paid_contract_structure_error(&outcome, "repeats property", 1);
}

#[tokio::test]
async fn should_refuse_a_foreign_lookup_when_the_index_omits_the_owner() {
    let version = PlatformVersion::latest();
    let owner = owner_at(version.protocol_version);
    let (outcome, _) = register_foreign(&owner, requests_without_owner(), version).await;
    assert_invalid_foreign_lookup(outcome);
}

fn assert_invalid_foreign_lookup(outcome: Outcome) {
    let StateTransitionExecutionResult::PaidConsensusError { error, .. } = &outcome.block else {
        panic!("expected an invalid lookup, got {:?}", outcome.block);
    };
    assert_eq!(error.code(), 40137);
    let ConsensusError::StateError(StateError::ReferencedDocumentLookupInvalidError(e)) = error
    else {
        panic!("expected an invalid lookup, got {error:?}");
    };
    assert_eq!(e.path(), "vote.voterId");
    assert!(e.reason().contains(NO_INDEX), "{}", e.reason());
}
