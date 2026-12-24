//! Index selection for the reference from a post to its writer's handle.
use super::reference_test_setup::create_document;
use super::*;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::prelude::DataContract;
use drive::error::query::QuerySyntaxError;
use drive::error::Error as DriveError;
use drive::query::{WhereClause, WhereOperator};
use serde_json::json;

#[derive(Clone, Copy, Debug)]
enum Index {
    Repeated,
    RepeatedButCovered,
    Sparse,
    TooFar,
    SparseWithAlternative,
    Ordinary,
}

fn schema(index: Index) -> serde_json::Value {
    let mut properties = json!({ "name": { "type": "string", "maxLength": 32, "position": 0 } });
    let mut indices = json!([{
        "name": "byName", "properties": [{ "name": "asc" }, { "$ownerId": "asc" }], "unique": true
    }]);
    match index {
        Index::Repeated | Index::RepeatedButCovered | Index::TooFar => {
            indices[0]["properties"] = json!([{ "name": "asc" }, { "name": "asc" }]);
            if !matches!(index, Index::Repeated) {
                let mut fields = vec![json!({ "$ownerId": "asc" }), json!({ "name": "asc" })];
                if matches!(index, Index::TooFar) {
                    // The only matching index has three unused trailing properties.
                    for (position, field) in ["year", "month", "day"].into_iter().enumerate() {
                        properties[field] = json!({ "type": "integer", "position": position + 1 });
                        fields.push(json!({ (field): "asc" }));
                    }
                }
                indices.as_array_mut().unwrap().push(json!({
                    "name": "byOwner", "properties": fields,
                    "unique": false
                }));
            }
        }
        Index::Sparse | Index::SparseWithAlternative => indices[0]["skipIfAbsent"] = json!(true),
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
                "properties": properties,
                "indices": indices, "additionalProperties": false
            },
            "post": post
        }
    })
}

async fn check_lookup(index: Index) {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let state = platform.state.load_full();
    let (writer, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
    let mut rng = StdRng::seed_from_u64(4711);
    // Load repeated indexes as part of an existing contract, without registration checks.
    let repeated = matches!(
        index,
        Index::Repeated | Index::RepeatedButCovered | Index::TooFar
    );
    let contract = DataContract::from_json(schema(index), !repeated, platform_version).unwrap();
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
    let (_, result) = create_document(
        &platform,
        &state,
        &contract,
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

    let name = if matches!(index, Index::Sparse | Index::SparseWithAlternative) {
        ""
    } else {
        "alice"
    };
    if matches!(index, Index::TooFar) {
        // Distinguish a matching prefix beyond the distance limit from a missing index.
        let handle = contract.document_type_for_name("handle").unwrap();
        let mut query = DriveDocumentQuery::any_item_query(&contract, handle);
        for (field, value) in [
            ("name", name.into()),
            ("$ownerId", Value::Identifier(writer.id().to_buffer())),
        ] {
            query.internal_clauses.equal_clauses.insert(
                field.to_owned(),
                WhereClause {
                    field: field.to_owned(),
                    operator: WhereOperator::Equal,
                    value,
                },
            );
        }
        assert_matches!(
            query.find_best_index(platform_version),
            Err(DriveError::Query(QuerySyntaxError::QueryTooFarFromIndex(_)))
        );
    }
    let nonce = 2;
    let (_, result) = create_document(
        &platform,
        &state,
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
    match index {
        Index::Ordinary | Index::RepeatedButCovered | Index::SparseWithAlternative => {
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
        Index::Repeated | Index::Sparse | Index::TooFar => {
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
    }
}

#[tokio::test]
async fn should_refuse_a_lookup_missing_an_index_key_as_not_found() {
    check_lookup(Index::Repeated).await;
}

#[tokio::test]
async fn should_refuse_an_empty_lookup_key_on_a_sparse_index_as_not_found() {
    check_lookup(Index::Sparse).await;
}

#[tokio::test]
async fn should_refuse_a_lookup_too_far_from_the_index_as_not_found() {
    check_lookup(Index::TooFar).await;
}

#[tokio::test]
async fn should_resolve_a_lookup_through_any_index_that_serves_it() {
    check_lookup(Index::Ordinary).await;
    check_lookup(Index::RepeatedButCovered).await;
}

#[tokio::test]
async fn should_try_the_next_operand_when_no_index_serves_a_lookup() {
    check_lookup(Index::SparseWithAlternative).await;
}
