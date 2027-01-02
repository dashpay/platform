#[cfg(test)]
#[allow(clippy::module_inception, dead_code)]
pub mod test_utils {
    use crate::sdk::SDKWrapper;
    use crate::signer::{SignCompletionCallback, SignerVTable, VTableSigner};
    use crate::types::{dash_sdk_string_free, DashSDKPutSettings, SDKHandle};
    use crate::{dash_sdk_error_free, DashSDKErrorCode, DashSDKResult};
    use dash_context_provider::{ContractSource, SpvContextProvider};
    use dash_sdk::dpp::data_contract::DataContractFactory;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::v0::IdentityV0;
    use dash_sdk::dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dash_sdk::dpp::platform_value::platform_value;
    use dash_sdk::dpp::platform_value::BinaryData;
    use dash_sdk::dpp::prelude::{DataContract, Identifier};
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use rs_sdk_trusted_context_provider::LocalContextResolver;
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_void};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // Helper function to create a mock SDK handle
    pub fn create_mock_sdk_handle() -> *mut SDKHandle {
        let wrapper = Box::new(SDKWrapper::new_mock());
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    /// A mock SDK handle pinned to the latest protocol version, for calls that need a feature
    /// the default mock's version does not have yet.
    pub fn create_mock_sdk_handle_at_latest_version() -> *mut SDKHandle {
        create_mock_sdk_handle_at(PlatformVersion::latest())
    }

    /// A mock SDK handle pinned to `platform_version`.
    pub fn create_mock_sdk_handle_at(platform_version: &'static PlatformVersion) -> *mut SDKHandle {
        let mut wrapper = SDKWrapper::new_mock();
        wrapper.sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(platform_version)
            .build()
            .expect("a mock SDK at the version asked for");
        Box::into_raw(Box::new(wrapper)) as *mut SDKHandle
    }

    /// The JSON value of a string result, or its error code and message; frees both.
    pub fn take_json_result(
        result: DashSDKResult,
    ) -> Result<serde_json::Value, (DashSDKErrorCode, String)> {
        unsafe {
            if !result.error.is_null() {
                let error = &*result.error;
                let outcome = (
                    error.code,
                    CStr::from_ptr(error.message).to_string_lossy().into_owned(),
                );
                dash_sdk_error_free(result.error);
                return Err(outcome);
            }
            let text = result.data as *mut c_char;
            let value =
                serde_json::from_str(&CStr::from_ptr(text).to_string_lossy()).expect("JSON result");
            dash_sdk_string_free(text);
            Ok(value)
        }
    }

    /// A mock SDK handle that builds at the latest protocol version, on a network a verified
    /// answer showed at `network_version`.
    pub fn create_mock_sdk_handle_on_network(network_version: u32) -> *mut SDKHandle {
        let handle = create_mock_sdk_handle_at_latest_version();
        // SAFETY: the handle was just made from a boxed SDKWrapper.
        let wrapper = unsafe { &*(handle as *const SDKWrapper) };
        wrapper
            .sdk
            .mock_verified_protocol_version(network_version)
            .expect("a mock SDK takes a verified protocol version");
        handle
    }

    /// [`create_identity_with_classical_master_key`] with an ECDSA_HASH160 AUTHENTICATION key
    /// at HIGH as key 1: a classical key Platform refuses for a new identity from protocol
    /// version 16. A hash key carries no proof of possession, so a put still signs one key.
    pub fn create_identity_with_a_hash160_key() -> Box<Identity> {
        let mut identity = create_identity_with_classical_master_key();
        let Identity::V0(v0) = &mut *identity;
        v0.public_keys.insert(
            1,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: 1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                key_type: KeyType::ECDSA_HASH160,
                read_only: false,
                data: BinaryData::new(vec![1u8; 20]),
                disabled_at: None,
                contract_bounds: None,
            }),
        );
        identity
    }

    /// A new identity whose only key is a secp256k1 AUTHENTICATION MASTER key at id 0: a
    /// classical master key, which Platform still takes for a new identity at protocol version
    /// 16, as it did before.
    pub fn create_identity_with_classical_master_key() -> Box<Identity> {
        let key = *create_mock_identity_public_key_with_id(0);
        Box::new(Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: [(0, key)].into(),
            balance: 0,
            revision: 0,
        }))
    }

    /// Counts the signatures asked of the signer in the `AtomicUsize` its context holds a share
    /// of, and answers each with a 65-byte all-zero signature.
    unsafe extern "C" fn counting_sign_callback(
        signer: *const c_void,
        _pubkey_bytes: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut c_void,
        completion: SignCompletionCallback,
    ) {
        (*(signer as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
        let signature = [0u8; 65];
        completion(
            completion_ctx,
            signature.as_ptr(),
            signature.len(),
            0,
            std::ptr::null(),
        );
    }

    /// Releases the counting signer's share of its counter.
    unsafe extern "C" fn counting_destroy_callback(signer: *mut c_void) {
        drop(Arc::from_raw(signer as *const AtomicUsize));
    }

    /// A signer that counts every signature asked of it, and its counter, so a test can tell
    /// whether a call signed anything. The signer holds its own share of the counter, so either
    /// may outlive the other.
    pub fn create_counting_signer() -> (Box<VTableSigner>, Arc<AtomicUsize>) {
        let signed = Arc::new(AtomicUsize::new(0));
        let vtable = Box::into_raw(Box::new(SignerVTable {
            sign_async: counting_sign_callback,
            can_sign_with: mock_can_sign_callback,
            destroy: counting_destroy_callback,
        }));
        let context = Arc::into_raw(Arc::clone(&signed)) as *mut c_void;
        // SAFETY: the vtable was just made with Box::into_raw and the signer owns it from here;
        // the context is a share of `signed`, which the signer's destroy callback releases.
        let signer = Box::new(unsafe { VTableSigner::from_callback(context, vtable, true) });
        (signer, signed)
    }

    /// A current SPV provider that resolves local contracts without a trusted-provider cache.
    pub fn create_mock_sdk_handle_with_current_contracts(
        contracts: Vec<DataContract>,
    ) -> *mut SDKHandle {
        let local_contracts = LocalContextResolver::new();
        local_contracts.add_known_contracts(contracts);
        let wrapper = SDKWrapper::new_mock();
        assert!(wrapper.trusted_provider.is_none());
        wrapper
            .sdk
            .set_context_provider(SpvContextProvider::new(
                Arc::new(local_contracts) as Arc<dyn ContractSource>,
                wrapper.sdk.network,
            ))
            .expect("a provider for the mock SDK's network");
        Box::into_raw(Box::new(wrapper)) as *mut SDKHandle
    }

    // Helper function to destroy a mock SDK handle
    pub fn destroy_mock_sdk_handle(handle: *mut SDKHandle) {
        unsafe {
            crate::sdk::dash_sdk_destroy(handle);
        }
    }

    // Helper function to create a mock identity public key
    pub fn create_mock_identity_public_key() -> Box<IdentityPublicKey> {
        create_mock_identity_public_key_with_id(1)
    }

    // Helper function to create a mock identity public key with specific ID
    pub fn create_mock_identity_public_key_with_id(id: u64) -> Box<IdentityPublicKey> {
        Box::new(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: id as u32,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![0u8; 33]),
            disabled_at: None,
            contract_bounds: None,
        }))
    }

    // Mock async sign callback for testing. Immediately invokes the
    // completion callback with a fake 64-byte all-zero signature, which is
    // enough to drive FFI entry points that only care that "a signer ran".
    pub unsafe extern "C" fn mock_sign_async_callback(
        _signer: *const c_void,
        _pubkey_bytes: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
        _data: *const u8,
        _data_len: usize,
        completion_ctx: *mut c_void,
        completion: SignCompletionCallback,
    ) {
        let signature = [0u8; 64];
        completion(
            completion_ctx,
            signature.as_ptr(),
            signature.len(),
            0,
            std::ptr::null(),
        );
    }

    // Mock can sign callback for vtable
    pub unsafe extern "C" fn mock_can_sign_callback(
        _signer: *const c_void,
        _pubkey_bytes: *const u8,
        _pubkey_len: usize,
        _key_type: u8,
    ) -> bool {
        true
    }

    // Mock destroy callback (no-op).
    pub unsafe extern "C" fn mock_destroy_callback(_signer: *mut c_void) {}

    // Helper function to create a mock signer that exercises the C-callback
    // path of VTableSigner. The vtable is heap-allocated and owned by the
    // VTableSigner (it will free itself on drop).
    pub fn create_mock_signer() -> Box<VTableSigner> {
        let vtable = Box::new(SignerVTable {
            sign_async: mock_sign_async_callback,
            can_sign_with: mock_can_sign_callback,
            destroy: mock_destroy_callback,
        });
        let vtable_ptr = Box::into_raw(vtable);
        // SAFETY: we just produced the vtable via Box::into_raw and take
        // ownership of it here (owns_vtable = true).
        Box::new(unsafe { VTableSigner::from_callback(std::ptr::null_mut(), vtable_ptr, true) })
    }

    // Helper function to create a valid transition owner ID
    pub fn create_valid_transition_owner_id() -> [u8; 32] {
        [1u8; 32]
    }

    // Helper function to create a valid recipient/target identity ID
    pub fn create_valid_recipient_id() -> [u8; 32] {
        [2u8; 32]
    }

    // Helper function to create default put settings
    pub fn create_put_settings() -> DashSDKPutSettings {
        DashSDKPutSettings {
            connect_timeout_ms: 0,
            timeout_ms: 0,
            retries: 0,
            ban_failed_address: false,
            identity_nonce_stale_time_s: 0,
            user_fee_increase: 0,
            allow_signing_with_any_security_level: false,
            allow_signing_with_any_purpose: false,
            wait_timeout_ms: 0,
            skip_state_before_block: false,
        }
    }

    // Helper function to convert DashSDKPutSettings to PutSettings
    pub fn convert_put_settings(settings: DashSDKPutSettings) -> PutSettings {
        use dash_sdk::dapi_client::RequestSettings;
        use std::time::Duration;

        PutSettings {
            request_settings: RequestSettings {
                timeout: Some(Duration::from_millis(settings.timeout_ms)),
                retries: Some(settings.retries as usize),
                ban_failed_address: Some(settings.ban_failed_address),
                ..Default::default()
            },
            identity_nonce_stale_time_s: Some(settings.identity_nonce_stale_time_s),
            user_fee_increase: Some(settings.user_fee_increase),
            state_transition_creation_options: None,
            wait_timeout: if settings.wait_timeout_ms > 0 {
                Some(Duration::from_millis(settings.wait_timeout_ms))
            } else {
                None
            },
            prove_state_before_block: None,
        }
    }

    // Helper function to create a C string
    pub fn create_c_string(s: &str) -> *mut std::os::raw::c_char {
        CString::new(s).unwrap().into_raw()
    }

    // Helper function to cleanup a C string pointer
    pub unsafe fn cleanup_c_string(ptr: *mut std::os::raw::c_char) {
        if !ptr.is_null() {
            let _ = CString::from_raw(ptr);
        }
    }

    // Helper function to cleanup an optional C string pointer
    pub unsafe fn cleanup_optional_c_string(ptr: *const std::os::raw::c_char) {
        if !ptr.is_null() {
            let _ = CString::from_raw(ptr as *mut std::os::raw::c_char);
        }
    }

    // Helper function to create a mock data contract
    pub fn create_mock_data_contract() -> Box<DataContract> {
        let protocol_version = PlatformVersion::latest().protocol_version;

        let documents = platform_value!({
            "testDoc": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "position": 0
                    },
                    "age": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 150,
                        "position": 1
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        });

        let factory = DataContractFactory::new(protocol_version).expect("Failed to create factory");

        let owner_id = Identifier::from_bytes(&[1u8; 32]).unwrap();
        let identity_nonce = 1u64;

        let created_contract = factory
            .create_with_value_config(owner_id, identity_nonce, documents, None, None)
            .expect("Failed to create data contract");

        Box::new(created_contract.data_contract().clone())
    }
}
