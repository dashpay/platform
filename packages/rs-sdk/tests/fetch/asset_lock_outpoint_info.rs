//! Fetch through recorded transport answers, with real proof verification.
//!
//! The answers wrap the proof verifier's `asset-lock-outpoint` GroveDB vectors in an
//! envelope signed by its test quorum: metadata height 100, Core height 42, round 1, time
//! 1_000_000, protocol 16, chain `asset-lock-test`. Only the [`TestQuorum`] provider
//! trusts them.

use dapi_grpc::platform::v0::get_path_elements_response::{
    get_path_elements_response_v0::Result as ResponseResult, Version,
};
use dapi_grpc::platform::v0::GetPathElementsResponse;
use dapi_grpc::Message;
use dash_sdk::platform::asset_lock_outpoint_info::AssetLockOutpointInfoQuery;
use dash_sdk::platform::{Fetch, Query};
use dash_sdk::{Error, Sdk, SdkBuilder};
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::dashcore::{OutPoint, Txid};
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::fixtures::{TestQuorum, QUORUM_HASH, QUORUM_TYPE};
use rs_dapi_client::{DumpData, ExecutionResponse, RequestSettings};
use std::sync::Arc;

/// Signed proof that the outpoint `[2; 36]` is not stored.
const NOT_PRESENT_RESPONSE: &str =
    include_str!("../vectors/asset_lock_outpoint_info/not_present.response.hex");
/// Signed proof that the outpoint `[3; 36]` has 25 of 100 credits left.
const PARTIALLY_CONSUMED_RESPONSE: &str =
    include_str!("../vectors/asset_lock_outpoint_info/partially_consumed.response.hex");

fn query(key: [u8; 36]) -> AssetLockOutpointInfoQuery {
    let (txid, vout) = key.split_at(32);
    AssetLockOutpointInfoQuery {
        outpoint: OutPoint::new(
            Txid::from_byte_array(txid.try_into().expect("should be a 32-byte txid")),
            u32::from_le_bytes(vout.try_into().expect("should be a 4-byte index")),
        ),
    }
}

fn response(hex_response: &str) -> GetPathElementsResponse {
    let bytes = hex::decode(hex_response.trim()).expect("should decode the recorded answer");
    GetPathElementsResponse::decode(bytes.as_slice()).expect("should decode the answer")
}

/// An SDK that answers `query` with `response` and verifies it against `provider`.
fn sdk_for(
    query: &AssetLockOutpointInfoQuery,
    response: GetPathElementsResponse,
    provider: Arc<TestQuorum>,
) -> Sdk {
    let request = query
        .query(&Sdk::new_mock().query_settings())
        .expect("should build a proved request");
    let response = Ok(ExecutionResponse {
        inner: response,
        retries: 0,
        address: "http://127.0.0.1:9000"
            .parse()
            .expect("should parse the address"),
    });
    let dir = tempfile::TempDir::new().expect("should create a directory");
    let dump = DumpData::new(&request, &response);
    dump.save(
        &dir.path()
            .join(dump.filename().expect("should name the record")),
    )
    .expect("should save the recorded answer");
    SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider_arc(provider)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .with_dump_dir(dir.path())
        .build()
        .expect("should build an SDK that verifies proofs")
}

#[tokio::test]
async fn should_fetch_a_proved_absent_asset_lock_outpoint() {
    let provider = Arc::new(TestQuorum::new());
    let query = query([2; 36]);
    let sdk = sdk_for(&query, response(NOT_PRESENT_RESPONSE), provider.clone());

    let info = StoredAssetLockInfo::fetch(&sdk, query)
        .await
        .expect("should fetch");

    assert_eq!(info, Some(StoredAssetLockInfo::NotPresent));
    assert_eq!(
        *provider
            .verified
            .lock()
            .expect("should lock the verified heights"),
        vec![(QUORUM_TYPE, QUORUM_HASH, 42)]
    );
}

#[tokio::test]
async fn should_fetch_a_partially_consumed_asset_lock_outpoint() {
    let provider = Arc::new(TestQuorum::new());
    let query = query([3; 36]);
    let sdk = sdk_for(&query, response(PARTIALLY_CONSUMED_RESPONSE), provider);

    let info = StoredAssetLockInfo::fetch(&sdk, query)
        .await
        .expect("should fetch");

    let Some(StoredAssetLockInfo::PartiallyConsumed(value)) = info else {
        panic!("expected a partially consumed asset lock, got {info:?}");
    };
    assert_eq!(value.remaining_credit_value(), 25);
}

#[tokio::test]
async fn should_not_fetch_an_asset_lock_outpoint_as_absent_from_an_unverified_answer() {
    let mut bad_signature = response(NOT_PRESENT_RESPONSE);
    let Some(Version::V0(v0)) = bad_signature.version.as_mut() else {
        panic!("expected a V0 answer");
    };
    let Some(ResponseResult::Proof(proof)) = &mut v0.result else {
        panic!("expected a proof");
    };
    proof.signature[0] ^= 1;

    // A signed proof about another outpoint: it hides what is stored under [1; 36].
    let another_outpoint = response(PARTIALLY_CONSUMED_RESPONSE);

    for (key, response) in [([2; 36], bad_signature), ([1; 36], another_outpoint)] {
        let provider = Arc::new(TestQuorum::new());
        let query = query(key);
        let sdk = sdk_for(&query, response, provider.clone());

        let error = StoredAssetLockInfo::fetch(&sdk, query)
            .await
            .expect_err("should refuse the answer");

        assert!(matches!(error, Error::Proof(_)), "{error:?}");
        assert!(provider
            .verified
            .lock()
            .expect("should lock the verified heights")
            .is_empty());
    }
}
