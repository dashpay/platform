//! DPNS `domain` documents through the SDK's `DocumentQuery`: the exact-label
//! lookup and the label-prefix search.
//!
//! The corpus stores a placeholder payload at the proven document position, so
//! the recorded proof of the signed root fails document decoding and the
//! verifier must never accept a response for either query. Before fuzzing, the
//! recorded proof of each query is checked to reach that decoding: the GroveDB
//! layer must prove the signed root and the placeholder payload for the query
//! the SDK's `DocumentQuery` converts to.
//!
//! A document response is refused before its proof is read unless its metadata
//! names the verifier's protocol version, so the metadata always does. The
//! fixture quorum signed only the first of `PLATFORM_VERSIONS`: under the
//! latest version the signature can never pass, and that run only looks for
//! crashes.

#![no_main]

use std::sync::{Arc, LazyLock};

use dapi_grpc::platform::v0::{get_documents_response, GetDocumentsResponse, ResponseMetadata};
use dash_platform_queries::documents::document_query::DocumentQuery;
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use drive::query::{DriveDocumentQuery, OrderClause, WhereClause, WhereOperator};
use drive_proof_verifier::types::Documents;
use drive_proof_verifier::Error;
use drive_proof_verifier_fuzz::{
    decode, dpns_contract, metadata, proof, verify, DPNS_DOMAIN_EXACT_PROOF,
    DPNS_DOMAIN_PREFIX_PROOF, PLATFORM_VERSIONS, SIGNED_ROOT_HASH,
};
use libfuzzer_sys::fuzz_target;

const DOMAIN: &str = "domain";

/// The placeholder payload the corpus stores at the proven document position.
const PLACEHOLDER_DOCUMENT: &[u8] = b"proved-dpns-document";

fn text_clause(field: &str, operator: WhereOperator, value: &str) -> WhereClause {
    WhereClause {
        field: field.to_string(),
        operator,
        value: Value::Text(value.to_string()),
    }
}

fn dpns_query(platform_version: &PlatformVersion) -> DocumentQuery {
    DocumentQuery::new(Arc::clone(dpns_contract(platform_version)), DOMAIN)
        .expect("DPNS defines the domain document type")
        .with_where(text_clause(
            "normalizedParentDomainName",
            WhereOperator::Equal,
            "dash",
        ))
}

fn resolve_name(platform_version: &PlatformVersion) -> DocumentQuery {
    dpns_query(platform_version)
        .with_where(text_clause(
            "normalizedLabel",
            WhereOperator::Equal,
            "alice",
        ))
        .with_limit(1)
}

fn search_names(platform_version: &PlatformVersion) -> DocumentQuery {
    dpns_query(platform_version)
        .with_where(text_clause(
            "normalizedLabel",
            WhereOperator::StartsWith,
            "ali",
        ))
        .with_order_by(OrderClause {
            field: "normalizedLabel".to_string(),
            ascending: true,
        })
        .with_limit(25)
}

fn documents(
    platform_version: &PlatformVersion,
    query: &DocumentQuery,
    grovedb_proof: &[u8],
) -> Result<Option<Documents>, Error> {
    verify::<DocumentQuery, Documents>(
        platform_version,
        query.clone(),
        GetDocumentsResponse {
            version: Some(get_documents_response::Version::V0(
                get_documents_response::GetDocumentsResponseV0 {
                    metadata: Some(ResponseMetadata {
                        protocol_version: platform_version.protocol_version,
                        ..metadata()
                    }),
                    result: Some(
                        get_documents_response::get_documents_response_v0::Result::Proof(proof(
                            grovedb_proof,
                        )),
                    ),
                },
            )),
        },
    )
}

/// Panics unless the recorded proof of `query` reaches document decoding, so
/// that the seeds exercise the decoder rather than failing earlier.
fn assert_reaches_decoding(
    platform_version: &PlatformVersion,
    query: &DocumentQuery,
    recorded_proof: &str,
) {
    let recorded_proof = decode(recorded_proof);
    let (root_hash, serialized) = DriveDocumentQuery::try_from(query)
        .expect("the SDK query must convert to a Drive query")
        .verify_proof_keep_serialized(&recorded_proof, platform_version)
        .expect("the recorded proof must verify at the GroveDB layer");
    assert_eq!(
        root_hash.as_slice(),
        decode(SIGNED_ROOT_HASH),
        "the recorded proof must prove the signed root"
    );
    assert_eq!(
        serialized,
        [PLACEHOLDER_DOCUMENT],
        "the recorded proof must prove the placeholder document"
    );
    let result = documents(platform_version, query, &recorded_proof);
    assert!(
        matches!(
            result,
            Err(Error::DriveError { .. } | Error::ProtocolError { .. })
        ),
        "the recorded proof must fail document decoding, got: {result:?}"
    );
}

static QUERIES: LazyLock<Vec<(&PlatformVersion, DocumentQuery)>> = LazyLock::new(|| {
    PLATFORM_VERSIONS
        .into_iter()
        .flat_map(|platform_version| {
            [
                (resolve_name(platform_version), DPNS_DOMAIN_EXACT_PROOF),
                (search_names(platform_version), DPNS_DOMAIN_PREFIX_PROOF),
            ]
            .map(|(query, recorded_proof)| {
                assert_reaches_decoding(platform_version, &query, recorded_proof);
                (platform_version, query)
            })
        })
        .collect()
});

fuzz_target!(|data: &[u8]| {
    for (platform_version, query) in QUERIES.iter() {
        if let Ok(documents) = documents(platform_version, query, data) {
            panic!(
                "a proof of the signed root verified to documents it does not hold: {documents:?}"
            );
        }
    }
});
