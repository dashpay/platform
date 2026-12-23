//! Index selection for the reference from a post to its writer's handle.
use super::reference_test_setup::{create_document, create_transition, process_and_commit};
use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::platform_types::platform::PlatformRef;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::prelude::DataContract;
use dpp::state_transition::StateTransition;
use serde_json::json;

#[derive(Clone, Copy, Debug)]
enum Index {
    Repeated,
    RepeatedWithCoveringIndex,
    Sparse,
    ForeignSparse,
    SparseWithAlternative,
    Ordinary,
}

fn schema(index: Index) -> serde_json::Value {
    let mut indices = json!([{
        "name": "byName", "properties": [{ "name": "asc" }, { "$ownerId": "asc" }], "unique": true
    }]);
    match index {
        Index::Repeated | Index::RepeatedWithCoveringIndex => {
            indices[0]["properties"] = json!([{ "name": "asc" }, { "name": "asc" }]);
            if matches!(index, Index::RepeatedWithCoveringIndex) {
                indices.as_array_mut().unwrap().push(json!({
                    "name": "byOwner", "properties": [{ "$ownerId": "asc" }, { "name": "asc" }],
                    "unique": false
                }));
            }
        }
        Index::Sparse | Index::ForeignSparse | Index::SparseWithAlternative => {
            indices[0]["skipIfAbsent"] = json!(true)
        }
        Index::Ordinary => {}
    }
    let mut post = json!({
        "type": "object", "documentsMutable": true,
        "properties": { "author": { "type": "string", "maxLength": 32, "position": 0 } },
        "required": ["author"], "additionalProperties": false
    });
    if matches!(index, Index::SparseWithAlternative) {
        post["ownerRefersTo"] = json!({
            "anyOf": [
                { "type": "permanentDocument", "documentType": "handle",
                  "findBy": { "name": "author", "$ownerId": "." } },
                { "type": "identity" }
            ]
        });
    } else {
        post["properties"]["author"]["refersTo"] = json!({
            "type": "permanentDocument", "documentType": "handle",
            "findBy": { "name": ".", "$ownerId": "$ownerId" }
        });
    }
    json!({
        "$formatVersion": "1", "version": 1,
        "id": "4uAB6wAdt6FJ7djwjYrLnooVhYeQpzgkssBmgmvZ9WnM",
        "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
        "documentSchemas": {
            "handle": {
                "type": "object", "documentsMutable": false, "canBeDeleted": false,
                "properties": { "name": { "type": "string", "maxLength": 32, "position": 0 } },
                "indices": indices, "additionalProperties": false
            },
            "post": post
        }
    })
}

async fn check_lookup(index: Index, block: bool, platform_version: &'static PlatformVersion) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let state = platform.state.load_full();
    let (writer, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
    let mut rng = StdRng::seed_from_u64(4711);
    let repeated = matches!(index, Index::Repeated | Index::RepeatedWithCoveringIndex);
    let sparse = matches!(
        index,
        Index::Sparse | Index::ForeignSparse | Index::SparseWithAlternative
    );
    let served = matches!(
        index,
        Index::Ordinary | Index::RepeatedWithCoveringIndex | Index::SparseWithAlternative
    );
    // A contract with a repeated index can be carried forward from protocol version 15.
    let registration = if repeated {
        PlatformVersion::get(15).unwrap()
    } else {
        platform_version
    };
    let mut schema = schema(index);
    let apply = |schema| {
        let contract = DataContract::from_json(schema, true, registration).unwrap();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .unwrap();
        contract
    };
    let handles = apply(schema.clone());
    let foreign = matches!(index, Index::ForeignSparse);
    let contract = if foreign {
        schema["documentSchemas"]
            .as_object_mut()
            .unwrap()
            .remove("handle");
        schema["documentSchemas"]["post"]["properties"]["author"]["refersTo"]["contractId"] =
            schema["id"].clone();
        schema["id"] = json!("DhEXtoZkTta7ttck76sRgzgaC2fbiQ3P5McBRxRb9zmV");
        apply(schema)
    } else {
        handles.clone()
    };
    let (_, result) = create_document(
        &platform,
        &state,
        &handles,
        "handle",
        &[("name", "alice".into())],
        writer.id(),
        &key,
        1,
        &signer,
        &mut rng,
        platform_version,
    )
    .await;
    assert_matches!(
        result.execution_results().as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    let name = if sparse { "" } else { "alice" };
    let nonce = if foreign { 1 } else { 2 };
    let (_, post) = create_transition(
        &contract,
        "post",
        &[("author", name.into())],
        writer.id(),
        &key,
        nonce,
        &signer,
        &mut rng,
        platform_version,
    )
    .await;
    if block {
        let result = process_and_commit(&platform, &state, &post, platform_version);
        if served {
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        } else {
            assert_matches!(result.execution_results().as_slice(),
                [PaidConsensusError { error, actual_fees, .. }]
                if error.code() == 40120 && actual_fees.processing_fee > 0);
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_contract_nonce(
                        writer.id().to_buffer(),
                        contract.id().to_buffer(),
                        true,
                        None,
                        platform_version
                    )
                    .unwrap(),
                Some(nonce)
            );
        }
    } else {
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let check = |transition: &StateTransition, expected: &[u32]| {
            let raw = transition.serialize_to_bytes().unwrap();
            for level in [FirstTimeCheck, Recheck] {
                let result = platform
                    .check_tx(&raw, level, &platform_ref, platform_version)
                    .unwrap();
                let codes: Vec<_> = result.errors.iter().map(|error| error.code()).collect();
                assert_eq!(
                    codes, expected,
                    "{index:?} {level:?} at {}",
                    platform_version.protocol_version
                );
            }
        };
        check(&post, if served { &[] } else { &[40120] });
        if matches!(index, Index::Sparse) {
            // A nonempty value on this same index is admissible. Changing it
            // to the empty string on a replace also checks index selection.
            let (mut existing, result) = create_document(
                &platform,
                &state,
                &contract,
                "post",
                &[("author", "alice".into())],
                writer.id(),
                &key,
                2,
                &signer,
                &mut rng,
                platform_version,
            )
            .await;
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            existing.increment_revision().unwrap();
            existing.set("author", Value::Text(String::new()));
            let replacement = BatchTransition::new_document_replacement_transition_from_document(
                existing,
                contract.document_type_for_name("post").unwrap(),
                &key,
                3,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .unwrap();
            check(&replacement, &[40120]);
        }
    }
}

#[tokio::test]
async fn should_refuse_a_lookup_missing_an_index_key_as_not_found() {
    check_lookup(Index::Repeated, true, PlatformVersion::latest()).await;
}

#[tokio::test]
async fn should_refuse_an_empty_lookup_key_on_a_sparse_index_as_not_found() {
    check_lookup(Index::Sparse, true, PlatformVersion::latest()).await;
}

#[tokio::test]
async fn should_resolve_a_lookup_through_any_index_that_serves_it() {
    for index in [Index::Ordinary, Index::RepeatedWithCoveringIndex] {
        check_lookup(index, true, PlatformVersion::latest()).await;
    }
}

#[tokio::test]
async fn should_try_the_next_operand_when_no_index_serves_a_lookup() {
    for block in [false, true] {
        check_lookup(
            Index::SparseWithAlternative,
            block,
            PlatformVersion::latest(),
        )
        .await;
    }
}

#[tokio::test]
async fn should_check_lookup_index_selection_at_admission_and_recheck() {
    for version in [
        PlatformVersion::get(14).unwrap(),
        PlatformVersion::get(15).unwrap(),
        PlatformVersion::latest(),
    ] {
        for index in [
            Index::Ordinary,
            Index::RepeatedWithCoveringIndex,
            Index::Sparse,
            Index::ForeignSparse,
            Index::Repeated,
        ] {
            check_lookup(index, false, version).await;
        }
    }
}
