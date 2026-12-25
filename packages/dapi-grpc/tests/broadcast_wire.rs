#![cfg(all(
    feature = "platform",
    any(feature = "client", feature = "server", target_arch = "wasm32")
))]

use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dapi_grpc::Message;

#[test]
fn should_keep_legacy_bytes_and_round_trip_a_witness() {
    let legacy = [10, 2, 1, 2];
    let mut request = BroadcastStateTransitionRequest::decode(&legacy[..]).unwrap();
    assert_eq!(request.state_transition, [1, 2]);
    assert!(request.witness.is_empty());
    assert_eq!(request.encode_to_vec(), legacy);
    request.witness = vec![3, 4];
    let pair = request.encode_to_vec();
    assert_eq!(pair, [10, 2, 1, 2, 18, 2, 3, 4]);
    assert_eq!(
        BroadcastStateTransitionRequest::decode(&pair[..]).unwrap(),
        request
    );
}

#[cfg(feature = "mocks")]
#[test]
fn should_preserve_legacy_broadcast_mock_keys() {
    let fixture = r#"{"state_transition":[1,2]}"#;
    let request: BroadcastStateTransitionRequest = serde_json::from_str(fixture).unwrap();
    assert!(request.witness.is_empty());
    assert_eq!(serde_json::to_string(&request).unwrap(), fixture);
}
