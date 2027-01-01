use super::*;
use crate::test_utils::test_utils::{
    create_mock_sdk_handle_at_latest_version, destroy_mock_sdk_handle,
};
use crate::{dash_sdk_result_free, dash_sdk_signer_destroy, DashSDKErrorCode};
use std::ffi::CStr;

unsafe fn take(mut result: DashSDKResult) -> Value {
    assert!(result.error.is_null());
    assert!(!result.data.is_null());
    let value = serde_json::from_slice(CStr::from_ptr(result.data.cast()).to_bytes()).unwrap();
    dash_sdk_result_free(&mut result);
    assert!(result.data.is_null());
    value
}

#[test]
fn should_preserve_opaque_bytes_and_the_dpp_id() {
    let transaction = [0xff, 0, 128];
    let witness = [0, 255, 1];
    let expected = RawStateTransition {
        transaction: transaction.to_vec(),
        witness: None,
    }
    .id();
    for (p, len, value) in [
        (witness.as_ptr(), witness.len(), json!("00ff01")),
        (witness.as_ptr(), 0, Value::Null),
        (ptr::null(), 0, Value::Null),
    ] {
        let attempt = unsafe {
            take(dash_sdk_transition_pair(
                transaction.as_ptr(),
                transaction.len(),
                p,
                len,
            ))
        };
        assert_eq!(attempt["transaction"], "ff0080");
        assert_eq!(attempt["witness"], value);
        assert_eq!(attempt["id"], hex::encode(expected));
    }
}

#[test]
fn should_accept_a_null_transaction_pointer_for_zero_length() {
    let empty = [];
    unsafe {
        let null = take(dash_sdk_transition_pair(ptr::null(), 0, ptr::null(), 0));
        let nonnull = take(dash_sdk_transition_pair(empty.as_ptr(), 0, ptr::null(), 0));
        assert_eq!(null["transaction"], "");
        assert_eq!(null, nonnull);
    }
}

#[test]
fn should_reject_null_inputs_and_release_errors() {
    let tx = [1];
    unsafe {
        for mut result in [
            dash_sdk_transition_pair(ptr::null(), 1, ptr::null(), 0),
            dash_sdk_transition_pair(tx.as_ptr(), 1, ptr::null(), 1),
            dash_sdk_transition_broadcast(ptr::null_mut(), tx.as_ptr(), 1, ptr::null(), 0),
            dash_sdk_verified_transition_receipt(ptr::null_mut(), tx.as_ptr(), 1, ptr::null(), 0),
            dash_sdk_identity_intent_attempt(ptr::null(), false),
        ] {
            assert!(result.data.is_null());
            assert!(!result.error.is_null());
            dash_sdk_result_free(&mut result);
            assert!(result.error.is_null());
        }
        dash_sdk_identity_intent_destroy(ptr::null_mut());
    }
}

#[test]
fn should_delegate_invalid_submissions_to_the_sdk() {
    let sdk = create_mock_sdk_handle_at_latest_version();
    let tx = [0xff];
    unsafe {
        let mut result = dash_sdk_transition_broadcast(sdk, tx.as_ptr(), 1, ptr::null(), 0);
        assert!(!result.error.is_null());
        dash_sdk_result_free(&mut result);
    }
    destroy_mock_sdk_handle(sdk);
}

fn intent_inputs() -> (SDKWrapper, IdentityPublicKey, *mut SignerHandle, Vec<u8>) {
    use crate::batch::tests::{batch_version, critical_key};
    use crate::signer_handle_from_single_key;
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dash_sdk::dpp::identity::Purpose;
    use dash_sdk::dpp::prelude::Identifier;
    use dash_sdk::dpp::serialization::PlatformSerializable;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
    use simple_signer::SingleKeySigner;

    // Register both test versions before the SDK looks one up by number.
    batch_version();
    let mut wrapper = SDKWrapper::new_mock();
    wrapper.sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(&TEST_PLATFORM_V8)
        .build()
        .unwrap();
    let mut key = critical_key();
    key.set_purpose(Purpose::TRANSFER);
    let signer = signer_handle_from_single_key(
        SingleKeySigner::new_from_slice(&[4; 32], Network::Testnet).unwrap(),
    );
    let unsigned: StateTransition = IdentityCreditTransferTransitionV0 {
        identity_id: Identifier::new([2; 32]),
        recipient_id: Identifier::new([4; 32]),
        nonce: 1,
        amount: 1_000_000,
        ..Default::default()
    }
    .into();
    let bytes = unsigned.serialize_to_bytes().unwrap();
    (wrapper, key, signer, bytes)
}

#[test]
fn should_reject_null_intent_inputs_and_clear_the_sign_output() {
    unsafe extern "C" fn refuse(_: *mut c_void, _: *const c_char) -> bool {
        false
    }

    unsafe fn rejected(mut result: DashSDKResult) {
        assert!(result.data.is_null());
        assert!(!result.error.is_null());
        assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
        dash_sdk_result_free(&mut result);
        assert!(result.error.is_null());
    }

    let (mut wrapper, key, signer, bytes) = intent_inputs();
    let sdk = ptr::from_mut(&mut wrapper).cast();
    let key = ptr::from_ref(&key).cast();
    let unsigned = bytes.as_ptr();
    let mut intent = ptr::null_mut();
    unsafe {
        let sign = |sdk, unsigned, key, signer, out| {
            dash_sdk_identity_intent_sign(sdk, unsigned, bytes.len(), key, signer, ptr::null(), out)
        };
        rejected(sign(sdk, unsigned, key, signer, ptr::null_mut()));
        take(sign(sdk, unsigned, key, signer, &mut intent));
        assert!(!intent.is_null());
        for (sdk, unsigned, key, signer) in [
            (ptr::null_mut(), unsigned, key, signer.cast_const()),
            (sdk, ptr::null(), key, signer.cast_const()),
            (sdk, unsigned, ptr::null(), signer.cast_const()),
            (sdk, unsigned, key, ptr::null()),
        ] {
            for mut out in [intent, ptr::null_mut()] {
                rejected(sign(sdk, unsigned, key, signer, &mut out));
                assert!(out.is_null());
            }
        }

        let submit = |sdk, intent, signer, persist| {
            dash_sdk_identity_intent_submit(sdk, intent, signer, persist, ptr::null_mut())
        };
        rejected(submit(ptr::null_mut(), intent, signer, Some(refuse)));
        rejected(submit(sdk, ptr::null_mut(), signer, Some(refuse)));
        rejected(submit(sdk, intent, ptr::null(), Some(refuse)));
        rejected(submit(sdk, intent, signer, None));
        dash_sdk_identity_intent_destroy(intent);
        dash_sdk_signer_destroy(signer);
    }
}

#[test]
fn should_retain_the_fallback_when_persistence_fails() {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::{DapiClientError, DumpData, ExecutionError};
    use dash_sdk::dapi_grpc::{platform::v0::BroadcastStateTransitionRequest, tonic::Status};

    unsafe extern "C" fn refuse(context: *mut c_void, text: *const c_char) -> bool {
        let writes = &mut *context.cast::<Vec<Value>>();
        if let Ok(value) = serde_json::from_slice(CStr::from_ptr(text).to_bytes()) {
            writes.push(value);
        }
        false
    }

    let (mut wrapper, key, signer, bytes) = intent_inputs();
    let mut intent = ptr::null_mut();
    let first = unsafe {
        take(dash_sdk_identity_intent_sign(
            ptr::from_mut(&mut wrapper).cast(),
            bytes.as_ptr(),
            bytes.len(),
            ptr::from_ref(&key).cast(),
            signer,
            ptr::null(),
            &mut intent,
        ))
    };
    assert!(!intent.is_null());
    let request = BroadcastStateTransitionRequest {
        state_transition: hex::decode(first["transaction"].as_str().unwrap()).unwrap(),
        witness: hex::decode(first["witness"].as_str().unwrap()).unwrap(),
    };
    let mut status = Status::failed_precondition("not active");
    status
        .metadata_mut()
        .insert("code", "-32008".parse().unwrap());
    let dump = DumpData::new(
        &request,
        &Err(ExecutionError {
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            possibly_accepted: false,
            address: None,
            retries: 0,
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    dump.save(&dir.path().join(dump.filename().unwrap()))
        .unwrap();
    wrapper
        .sdk
        .mock()
        .load_expectations_sync(dir.path())
        .unwrap();
    let sdk = ptr::from_mut(&mut wrapper).cast();
    let mut writes = Vec::<Value>::new();
    unsafe {
        for _ in 0..2 {
            let mut result = dash_sdk_identity_intent_submit(
                sdk,
                intent,
                signer,
                Some(refuse),
                ptr::from_mut(&mut writes).cast(),
            );
            assert!(!result.error.is_null());
            dash_sdk_result_free(&mut result);
        }
        let current = take(dash_sdk_identity_intent_attempt(intent, false));
        assert_eq!(first, take(dash_sdk_identity_intent_attempt(intent, true)));
        assert_ne!(current["id"], first["id"]);
        assert!(current["witness"].is_null());
        assert_eq!(writes, vec![current.clone(), current.clone()]);
        let legacy = BroadcastStateTransitionRequest {
            state_transition: hex::decode(current["transaction"].as_str().unwrap()).unwrap(),
            witness: Vec::new(),
        };
        assert_eq!(
            wrapper
                .runtime
                .block_on(wrapper.sdk.mock().request_count(&request)),
            1
        );
        assert_eq!(
            wrapper
                .runtime
                .block_on(wrapper.sdk.mock().request_count(&legacy)),
            0
        );
        dash_sdk_identity_intent_destroy(intent);
        dash_sdk_signer_destroy(signer);
    }
}

#[test]
fn should_look_up_a_pruned_pair_by_its_id_without_treating_pending_as_a_receipt() {
    use dash_sdk::dapi_client::{DumpData, ExecutionResponse};
    use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_request::{
        GetRecentStateTransitionStatusRequestV0, Version as RequestVersion,
    };
    use dash_sdk::dapi_grpc::platform::v0::get_recent_state_transition_status_response::{
        get_recent_state_transition_status_response_v0::Status,
        GetRecentStateTransitionStatusResponseV0, Version as ResponseVersion,
    };
    use dash_sdk::dapi_grpc::platform::v0::{
        GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse,
    };

    let raw = RawStateTransition {
        transaction: vec![0xff, 0, 7],
        witness: None,
    };
    let request = GetRecentStateTransitionStatusRequest {
        version: Some(RequestVersion::V0(
            GetRecentStateTransitionStatusRequestV0 {
                state_transition_hash: raw.id().to_vec(),
            },
        )),
    };
    let response = GetRecentStateTransitionStatusResponse {
        version: Some(ResponseVersion::V0(
            GetRecentStateTransitionStatusResponseV0 {
                status: Some(Status::Pending(Default::default())),
                metadata: None,
            },
        )),
    };
    let dump = DumpData::new(
        &request,
        &Ok(ExecutionResponse {
            inner: response,
            retries: 0,
            address: "http://127.0.0.1:9000".parse().unwrap(),
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    dump.save(&dir.path().join(dump.filename().unwrap()))
        .unwrap();
    let sdk = create_mock_sdk_handle_at_latest_version();
    unsafe {
        (*sdk.cast::<SDKWrapper>())
            .sdk
            .mock()
            .load_expectations_sync(dir.path())
            .unwrap();
        let value = take(dash_sdk_verified_transition_receipt(
            sdk,
            raw.transaction.as_ptr(),
            raw.transaction.len(),
            ptr::null(),
            0,
        ));
        assert_eq!(value["id"], hex::encode(raw.id()));
        assert_eq!(value.get("receipt"), Some(&Value::Null));
    }
    destroy_mock_sdk_handle(sdk);
}
