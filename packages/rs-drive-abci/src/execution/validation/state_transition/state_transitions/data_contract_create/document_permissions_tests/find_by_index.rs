//! Ordinary references use the same index coverage rule as shared roles.

use super::*;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::platform_value::string_encoding::Encoding;
use dpp::tests::json_document::json_document_to_json_value;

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

fn vote() -> Value {
    json_document_to_json_value(
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-foreign-valid.json",
    )
    .expect("the vote fixture")
}

const NO_INDEX: &str = "has no unique index over exactly ($ownerId, submittedCharterId)";

async fn register_local(requests: Value, platform_version: &PlatformVersion) -> Outcome {
    let owner = owner_at(platform_version.protocol_version);
    let mut contract = vote();
    let schemas = &mut contract["documentSchemas"];
    schemas["vote"]["properties"]["voterId"]["refersTo"]
        .as_object_mut()
        .expect("a reference")
        .remove("contractId");
    schemas["joinRequest"] = requests["documentSchemas"]["joinRequest"].clone();
    let contract = DataContract::from_json(contract, false, platform_version).expect("a contract");
    let (transition, _) = create_transition(&owner, contract, platform_version).await;
    process_create(&owner, bytes_of(&transition), platform_version)
}

#[tokio::test]
async fn should_register_a_local_lookup_when_the_index_omits_the_owner_at_protocol_version_15() {
    let outcome = register_local(join_requests(), PlatformVersion::get(15).unwrap()).await;
    assert_executed(&outcome, "the lookup at protocol version 15");
}

#[tokio::test]
async fn should_refuse_a_local_lookup_when_the_index_omits_the_owner() {
    let outcome = register_local(join_requests(), PlatformVersion::latest()).await;
    assert_paid_contract_structure_error_in_block(&outcome, NO_INDEX, 1);
}

#[tokio::test]
async fn should_register_a_local_lookup_with_an_exact_index_beside_a_repeated_one() {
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
    assert_executed(&outcome, "an index over both keys");
}

#[tokio::test]
async fn should_refuse_a_foreign_lookup_when_the_index_omits_the_owner() {
    let version = PlatformVersion::latest();
    let owner = owner_at(version.protocol_version);
    let (register, id) = create_transition(&owner, parsed(&join_requests()), version).await;
    assert_executed(
        &process_create(&owner, bytes_of(&register), version),
        "the repeated-property index alone",
    );

    let mut contract = vote();
    contract["documentSchemas"]["vote"]["properties"]["voterId"]["refersTo"]["contractId"] =
        json!(id.to_string(Encoding::Base58));
    let (transition, _) = create_transition_with_nonce(&owner, parsed(&contract), 2).await;
    let outcome = process_create(&owner, bytes_of(&transition), version);
    match outcome.block {
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::ReferencedDocumentLookupInvalidError(e)),
            ..
        } => {
            assert_eq!(e.path(), "vote.voterId");
            assert!(e.reason().contains(NO_INDEX), "{}", e.reason());
        }
        result => panic!("expected an invalid lookup, got {result:?}"),
    }
}
