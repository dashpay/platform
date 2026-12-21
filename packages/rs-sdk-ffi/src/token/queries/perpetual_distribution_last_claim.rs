//! Token perpetual distribution last claim query operations

use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Get token perpetual distribution last claim
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `token_id`: Base58-encoded token ID
/// - `identity_id`: Base58-encoded identity ID
///
/// # Returns
/// JSON string containing the last claim information, or no data and no
/// error (a null string) when Platform proves the identity has made no claim
/// of the token. The token's contract need not be loaded first: the SDK gives
/// it to its context provider when the provider does not hold it.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized SDKHandle.
/// - `token_id` and `identity_id` must be valid pointers to NUL-terminated C strings and readable during the call.
/// - The returned C string pointer (on success) must be freed by the caller using the SDK's free function to avoid memory leaks.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_token_get_perpetual_distribution_last_claim(
    sdk_handle: *const SDKHandle,
    token_id: *const c_char,
    identity_id: *const c_char,
) -> DashSDKResult {
    if sdk_handle.is_null() || token_id.is_null() || identity_id.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle, token ID, or identity ID is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    let id_str = match CStr::from_ptr(token_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let token_id = match Identifier::from_string(id_str, Encoding::Base58) {
        Ok(id) => id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid token ID: {}", e),
            ))
        }
    };

    let identity_id_str = match CStr::from_ptr(identity_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let identity_id = match Identifier::from_string(identity_id_str, Encoding::Base58) {
        Ok(id) => id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid identity ID: {}", e),
            ))
        }
    };

    let result: Result<Option<String>, FFIError> = wrapper.runtime.block_on(async {
        use dash_sdk::platform::query::TokenLastClaimQuery;
        use dash_sdk::platform::Fetch;

        let query = TokenLastClaimQuery {
            token_id,
            identity_id,
        };

        let last_claim = RewardDistributionMoment::fetch(&wrapper.sdk, query)
            .await
            .map_err(FFIError::from)?;

        // Convert RewardDistributionMoment to JSON
        Ok(last_claim.map(|moment| match moment {
            RewardDistributionMoment::TimeBasedMoment(ts) => format!(
                r#"{{"type":"time_based","timestamp_ms":{},"block_height":0}}"#,
                ts
            ),
            RewardDistributionMoment::BlockBasedMoment(height) => format!(
                r#"{{"type":"block_based","timestamp_ms":0,"block_height":{}}}"#,
                height
            ),
            RewardDistributionMoment::EpochBasedMoment(epoch) => format!(
                r#"{{"type":"epoch_based","timestamp_ms":0,"block_height":{}}}"#,
                epoch
            ),
        }))
    });

    match result {
        Ok(Some(json_str)) => {
            let c_str = match CString::new(json_str) {
                Ok(s) => s,
                Err(e) => {
                    return DashSDKResult::error(
                        FFIError::InternalError(format!("Failed to create CString: {}", e)).into(),
                    )
                }
            };
            DashSDKResult::success_string(c_str.into_raw())
        }
        // A proved absence is an answer, not an error.
        Ok(None) => DashSDKResult::success_string(std::ptr::null_mut()),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::destroy_mock_sdk_handle;
    use crate::{dash_sdk_error_free, dash_sdk_string_free, DashSDKResultDataType};
    use dash_context_provider::{ContractSource, SpvContextProvider};
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
    use dash_sdk::dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dash_sdk::dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
    use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
    use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
    use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
    use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
    use dash_sdk::dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
    use dash_sdk::dpp::data_contract::TokenConfiguration;
    use dash_sdk::dpp::tokens::contract_info::TokenContractInfo;
    use dash_sdk::platform::query::TokenLastClaimQuery;
    use rs_sdk_trusted_context_provider::LocalContextResolver;
    use std::sync::Arc;

    const TOKEN: [u8; 32] = [4u8; 32];
    const IDENTITY: [u8; 32] = [6u8; 32];

    /// A mock SDK whose context provider, the strict SPV one the mobile SDKs build, holds
    /// `configuration` under `TOKEN` when it is given one.
    fn mock_wrapper_holding(configuration: Option<TokenConfiguration>) -> Box<SDKWrapper> {
        let wrapper = Box::new(SDKWrapper::new_mock());
        let resolver = Arc::new(LocalContextResolver::new());
        if let Some(configuration) = configuration {
            resolver.add_known_token_configuration(Identifier::new(TOKEN), configuration);
        }
        wrapper
            .sdk
            .set_context_provider(SpvContextProvider::new(
                resolver as Arc<dyn ContractSource>,
                Network::Mainnet,
            ))
            .expect("the provider states no requirements");
        wrapper
    }

    /// A configuration with a block-based perpetual distribution, which the last claim's
    /// proof is read with.
    fn perpetual_configuration() -> TokenConfiguration {
        let mut configuration =
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        configuration
            .distribution_rules_mut()
            .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                TokenPerpetualDistributionV0 {
                    distribution_type: RewardDistributionType::BlockBasedDistribution {
                        interval: 10,
                        function: DistributionFunction::FixedAmount { amount: 100 },
                    },
                    distribution_recipient: TokenDistributionRecipient::ContractOwner,
                },
            )));
        configuration
    }

    /// A mock SDK handle that answers the last claim of `IDENTITY` on `TOKEN` with `claim`,
    /// whose provider holds the token's configuration, as one holding its contract does.
    fn mock_handle_answering(claim: Option<RewardDistributionMoment>) -> *mut SDKHandle {
        let mut wrapper = mock_wrapper_holding(Some(perpetual_configuration()));
        let query = TokenLastClaimQuery {
            token_id: Identifier::new(TOKEN),
            identity_id: Identifier::new(IDENTITY),
        };
        // The FFI entry point blocks on its own runtime, so this one must be gone first.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch::<RewardDistributionMoment, _>(query, claim)
                .await
                .expect("register the last claim answer");
        });
        drop(setup_runtime);
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    unsafe fn fetch(handle: *mut SDKHandle) -> DashSDKResult {
        let token = CString::new(Identifier::new(TOKEN).to_string(Encoding::Base58)).unwrap();
        let identity = CString::new(Identifier::new(IDENTITY).to_string(Encoding::Base58)).unwrap();
        dash_sdk_token_get_perpetual_distribution_last_claim(
            handle,
            token.as_ptr(),
            identity.as_ptr(),
        )
    }

    #[test]
    fn should_return_no_data_and_no_error_when_the_identity_made_no_claim() {
        let handle = mock_handle_answering(None);

        let result = unsafe { fetch(handle) };

        if !result.error.is_null() {
            let message = unsafe { CStr::from_ptr((*result.error).message) }
                .to_string_lossy()
                .into_owned();
            unsafe { dash_sdk_error_free(result.error) };
            panic!("no claim must not be an error, got: {message}");
        }
        assert!(result.data.is_null(), "no claim has no data");
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_return_the_last_claim_as_json() {
        let handle = mock_handle_answering(Some(RewardDistributionMoment::BlockBasedMoment(1200)));

        let result = unsafe { fetch(handle) };

        assert!(result.error.is_null(), "the call must succeed");
        assert_eq!(result.data_type, DashSDKResultDataType::String);
        assert!(!result.data.is_null(), "a present claim has data");
        let json = unsafe { CStr::from_ptr(result.data as *const c_char) }
            .to_string_lossy()
            .into_owned();
        unsafe { dash_sdk_string_free(result.data as *mut c_char) };
        assert_eq!(
            json,
            r#"{"type":"block_based","timestamp_ms":0,"block_height":1200}"#
        );
        destroy_mock_sdk_handle(handle);
    }

    /// A token the network does not have is reported as not found, the code a proved absence
    /// gets, not as an internal error.
    #[test]
    fn should_report_a_missing_token_as_not_found() {
        let mut wrapper = mock_wrapper_holding(None);
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch::<TokenContractInfo, _>(Identifier::new(TOKEN), None)
                .await
                .expect("register the contract info answer");
        });
        drop(setup_runtime);
        let handle = Box::into_raw(wrapper) as *mut SDKHandle;

        let result = unsafe { fetch(handle) };

        assert!(result.data.is_null());
        assert!(!result.error.is_null(), "a missing token is refused");
        assert_eq!(unsafe { (*result.error).code }, DashSDKErrorCode::NotFound);
        unsafe { dash_sdk_error_free(result.error) };
        destroy_mock_sdk_handle(handle);
    }
}
