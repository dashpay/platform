//! Fetch through raw transport recordings: no typed object/proof expectations.
//! The fixed response wraps the proof-verifier's GroveDB corpus in a synthetic
//! quorum-signed envelope. It is trusted only by the explicit TestQuorum provider.

use super::generated_data::{ASSET_LOCK_OUTPOINT, ASSET_LOCK_RESPONSE_HEX};
use dapi_grpc::platform::v0::get_asset_lock_outpoint_info_response::{
    get_asset_lock_outpoint_info_response_v0::Result as ResponseResult, AssetLockOutpointInfo,
    Version,
};
use dapi_grpc::platform::v0::GetAssetLockOutpointInfoResponse;
use dapi_grpc::Message;
use dash_sdk::platform::{Fetch, Query};
use dash_sdk::{Error, Sdk, SdkBuilder};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::dashcore::{OutPoint, Txid};
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::fixtures::{TestQuorum, QUORUM_HASH, QUORUM_TYPE};
use rs_dapi_client::{DumpData, ExecutionResponse, RequestSettings};
use std::sync::Arc;

fn outpoint() -> OutPoint {
    OutPoint::new(
        Txid::from_byte_array(ASSET_LOCK_OUTPOINT[..32].try_into().expect("txid")),
        u32::from_le_bytes(ASSET_LOCK_OUTPOINT[32..].try_into().expect("vout")),
    )
}

fn response() -> GetAssetLockOutpointInfoResponse {
    let bytes = hex::decode(ASSET_LOCK_RESPONSE_HEX.trim()).expect("signed fixture hex");
    GetAssetLockOutpointInfoResponse::decode(bytes.as_slice()).expect("protobuf response")
}

fn sdk_for(
    query: OutPoint,
    response: GetAssetLockOutpointInfoResponse,
    provider: Arc<TestQuorum>,
) -> Sdk {
    let request = query
        .query(&Sdk::new_mock().query_settings())
        .expect("proved request");
    let response = Ok(ExecutionResponse {
        inner: response,
        retries: 0,
        address: "http://127.0.0.1:9000".parse().expect("mock address"),
    });
    let dir = tempfile::TempDir::new().expect("raw response fixtures");
    let dump = DumpData::new(&request, &response);
    dump.save(&dir.path().join(dump.filename().expect("request key")))
        .expect("save raw response");
    SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider_arc(provider)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .with_dump_dir(dir.path())
        .build()
        .expect("SDK with real proof verification")
}

#[tokio::test]
async fn should_fetch_quorum_verified_asset_lock_outpoint_info() {
    let provider = Arc::new(TestQuorum::new());
    let sdk = sdk_for(outpoint(), response(), provider.clone());
    let info = StoredAssetLockInfo::fetch(&sdk, outpoint())
        .await
        .expect("verified fetch");
    assert_eq!(info, Some(StoredAssetLockInfo::FullyConsumed));
    assert_eq!(
        *provider.verified.lock().expect("verified heights"),
        vec![(QUORUM_TYPE, QUORUM_HASH, 42)]
    );
    // Typed Fetch expectations never record a verified network version.
    assert_eq!(sdk.protocol_version_info().verified_version, Some(16));
}

#[tokio::test]
async fn should_reject_unauthenticated_asset_lock_fetch_responses() {
    let mut bad_signature = response();
    let Version::V0(v0) = bad_signature.version.as_mut().expect("fixture version");
    let Some(ResponseResult::Proof(proof)) = &mut v0.result else {
        panic!("signed fixture proof")
    };
    proof.signature[0] ^= 1;
    let mut unproved = response();
    let Version::V0(v0) = unproved.version.as_mut().expect("fixture version");
    v0.result = Some(ResponseResult::AssetLockOutpointInfo(
        AssetLockOutpointInfo {
            status: 3,
            remaining_credits: None,
        },
    ));
    for response in [bad_signature, unproved] {
        let provider = Arc::new(TestQuorum::new());
        let sdk = sdk_for(outpoint(), response, provider.clone());
        let error = StoredAssetLockInfo::fetch(&sdk, outpoint())
            .await
            .expect_err("unverified state must not become a fetched object");
        assert!(matches!(error, Error::Proof(_)), "{error:?}");
        assert!(provider
            .verified
            .lock()
            .expect("verified heights")
            .is_empty());
        assert_eq!(sdk.protocol_version_info().verified_version, None);
    }
}

#[tokio::test]
async fn should_bind_asset_lock_fetch_to_the_requested_outpoint() {
    let provider = Arc::new(TestQuorum::new());
    let other = OutPoint::new(Txid::from_byte_array([2; 32]), 0);
    let sdk = sdk_for(other, response(), provider.clone());
    let error = StoredAssetLockInfo::fetch(&sdk, other)
        .await
        .expect_err("a proof of a different outpoint must not satisfy the fetch");
    assert!(matches!(error, Error::Proof(_)), "{error:?}");
    assert!(provider
        .verified
        .lock()
        .expect("verified heights")
        .is_empty());
    assert_eq!(sdk.protocol_version_info().verified_version, None);
}
