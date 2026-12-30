use crate::contested_resource::request_limit;
use crate::decision_proposal::optional_identifier;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dash_sdk::drive::query::contested_resource_votes_given_by_identity_query::ContestedResourceVotesGivenByIdentityQuery;
use dash_sdk::platform::{FetchMany, Identifier};
use dash_sdk::query_types::ResourceVoteWithCount;
use std::ffi::{c_char, c_void, CStr, CString};

/// Fetches one page of the contested resource votes of an identity
///
/// The votes come in the order of their vote poll ids. To read the next page, pass the
/// `vote_poll_id` of the last vote as `start_after`: Platform can not prove a page with an
/// offset, so none is offered.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `identity_id` - Base58-encoded identity identifier
/// * `limit` - Maximum number of votes to return (optional, 0 for the default limit); above
///   65535 it is refused
/// * `start_after` - Base58-encoded id of the vote poll the page starts after (optional, null
///   for the first page)
/// * `order_ascending` - Whether to order results in ascending order
///
/// # Returns
/// * JSON array of votes or null if not found. Each vote is an object with `vote_poll_id`,
///   `resource_vote_choice` and `vote_count`, the number of times the identity has voted on
///   that vote poll, the current vote included
/// * Error message if operation fails
///
/// # Safety
/// - `sdk_handle` must be a valid, non-null pointer to an initialized `SDKHandle`.
/// - `identity_id` must be a valid, non-null pointer to a NUL-terminated C string that remains valid during the call.
/// - `start_after` must be null or a valid pointer to a NUL-terminated C string that remains valid during the call.
/// - `limit` and `order_ascending` are passed by value; no references are retained.
/// - On success, the returned `DashSDKResult` may contain a heap-allocated C string; the caller must free
///   it using the SDK's free routine. The result can also contain no data (null pointer).
/// - All pointers provided to this function must be readable and valid.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_contested_resource_get_identity_votes(
    sdk_handle: *const SDKHandle,
    identity_id: *const c_char,
    limit: u32,
    start_after: *const c_char,
    order_ascending: bool,
) -> DashSDKResult {
    let limit = match request_limit(limit) {
        Ok(limit) => limit,
        Err(error) => return DashSDKResult::error(error),
    };
    let start_after = match optional_identifier(start_after, "start_after") {
        Ok(start_after) => start_after,
        Err(error) => return DashSDKResult::error(error.into()),
    };
    match get_contested_resource_identity_votes(
        sdk_handle,
        identity_id,
        limit,
        start_after,
        order_ascending,
    ) {
        Ok(Some(json)) => {
            let c_str = match CString::new(json) {
                Ok(s) => s,
                Err(e) => {
                    return DashSDKResult {
                        data_type: DashSDKResultDataType::NoData,
                        data: std::ptr::null_mut(),
                        error: Box::into_raw(Box::new(DashSDKError::new(
                            DashSDKErrorCode::InternalError,
                            format!("Failed to create CString: {}", e),
                        ))),
                    }
                }
            };
            DashSDKResult {
                data_type: DashSDKResultDataType::String,
                data: c_str.into_raw() as *mut c_void,
                error: std::ptr::null_mut(),
            }
        }
        Ok(None) => DashSDKResult {
            data_type: DashSDKResultDataType::NoData,
            data: std::ptr::null_mut(),
            error: std::ptr::null_mut(),
        },
        Err(e) => DashSDKResult {
            data_type: DashSDKResultDataType::NoData,
            data: std::ptr::null_mut(),
            error: Box::into_raw(Box::new(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                e,
            ))),
        },
    }
}

fn get_contested_resource_identity_votes(
    sdk_handle: *const SDKHandle,
    identity_id: *const c_char,
    limit: Option<u16>,
    start_after: Option<Identifier>,
    order_ascending: bool,
) -> Result<Option<String>, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    if identity_id.is_null() {
        return Err("Identity ID is null".to_string());
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let identity_id_str = unsafe {
        CStr::from_ptr(identity_id)
            .to_str()
            .map_err(|e| format!("Invalid UTF-8 in identity ID: {}", e))?
    };
    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    rt.block_on(async move {
        let identity_id_bytes = bs58::decode(identity_id_str)
            .into_vec()
            .map_err(|e| format!("Failed to decode identity ID: {}", e))?;

        let identity_id: [u8; 32] = identity_id_bytes
            .try_into()
            .map_err(|_| "Identity ID must be exactly 32 bytes".to_string())?;

        let identity_id = Identifier::new(identity_id);

        let query = ContestedResourceVotesGivenByIdentityQuery {
            identity_id,
            start_at: start_after.map(|vote_poll_id| (vote_poll_id.to_buffer(), false)),
            limit,
            // A query with an offset can not be proved.
            offset: None,
            order_ascending,
        };

        match ResourceVoteWithCount::fetch_many(&sdk, query).await {
            Ok(votes_map) => {
                if votes_map.is_empty() {
                    return Ok(None);
                }

                let votes_json: Vec<String> = votes_map
                    .iter()
                    .filter_map(|(vote_poll_id, vote_option)| {
                        vote_option.as_ref().map(|vote| {
                            let vote_type = match &vote.resource_vote.resource_vote_choice() {
                                    dash_sdk::dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice::TowardsIdentity(id) => {
                                        format!(r#"{{"type":"towards_identity","identity_id":"{}"}}"#,
                                            bs58::encode(id.as_bytes()).into_string())
                                    }
                                    dash_sdk::dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice::Abstain => {
                                        r#"{"type":"abstain"}"#.to_string()
                                    }
                                    dash_sdk::dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice::Lock => {
                                        r#"{"type":"lock"}"#.to_string()
                                    }
                            };

                        format!(
                            r#"{{"vote_poll_id":"{}","resource_vote_choice":{},"vote_count":{}}}"#,
                            bs58::encode(vote_poll_id.as_bytes()).into_string(),
                            vote_type,
                            vote.vote_count
                        )
                        })
                    })
                    .collect();

                Ok(Some(format!("[{}]", votes_json.join(","))))
            }
            Err(e) => Err(format!("Failed to fetch contested resource identity votes: {}", e)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::create_mock_sdk_handle;
    use dash_sdk::dpp::platform_value::string_encoding::Encoding;
    use dash_sdk::dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dash_sdk::dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dash_sdk::dpp::voting::vote_polls::VotePoll;
    use dash_sdk::dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
    use dash_sdk::dpp::voting::votes::resource_vote::ResourceVote;
    use dash_sdk::query_types::ResourceVotesByIdentity;

    #[test]
    fn test_get_contested_resource_identity_votes_null_handle() {
        unsafe {
            let result = dash_sdk_contested_resource_get_identity_votes(
                std::ptr::null(),
                CString::new("test").unwrap().as_ptr(),
                10,
                std::ptr::null(),
                true,
            );
            assert!(!result.error.is_null());
        }
    }

    #[test]
    fn test_get_contested_resource_identity_votes_null_identity_id() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let result = dash_sdk_contested_resource_get_identity_votes(
                handle,
                std::ptr::null(),
                10,
                std::ptr::null(),
                true,
            );
            assert!(!result.error.is_null());
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }

    fn abstain_vote(poll: u8) -> (Identifier, Option<ResourceVoteWithCount>) {
        (
            Identifier::new([poll; 32]),
            Some(ResourceVoteWithCount {
                resource_vote: ResourceVote::V0(ResourceVoteV0 {
                    vote_poll: VotePoll::ContestedDocumentResourceVotePoll(
                        ContestedDocumentResourceVotePoll {
                            contract_id: Identifier::new([1; 32]),
                            document_type_name: "domain".to_string(),
                            index_name: "parentNameAndLabel".to_string(),
                            index_values: vec![],
                        },
                    ),
                    resource_vote_choice: ResourceVoteChoice::Abstain,
                }),
                vote_count: 1,
            }),
        )
    }

    /// The mock answers the second page's query only when it starts after the first page's last
    /// vote poll, that poll excluded.
    #[test]
    fn should_start_the_page_after_the_given_vote_poll() {
        let voter = Identifier::new([4; 32]);
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        let page = |start_at| ContestedResourceVotesGivenByIdentityQuery {
            identity_id: voter,
            start_at,
            limit: Some(1),
            offset: None,
            order_ascending: true,
        };
        // The export blocks on a runtime of its own, so this one must be gone first.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            for (start_at, poll) in [(None, 5), (Some(([5; 32], false)), 6)] {
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many::<_, ResourceVoteWithCount, _, ResourceVotesByIdentity>(
                        page(start_at),
                        Some([abstain_vote(poll)].into_iter().collect()),
                    )
                    .await
                    .expect("register the page");
            }
        });
        drop(setup_runtime);
        let handle = Box::into_raw(wrapper) as *mut SDKHandle;
        let voter = CString::new(voter.to_string(Encoding::Base58)).expect("no NUL");
        let read_page = |start_after: *const c_char| -> String {
            let result = unsafe {
                dash_sdk_contested_resource_get_identity_votes(
                    handle,
                    voter.as_ptr(),
                    1,
                    start_after,
                    true,
                )
            };
            assert!(result.error.is_null(), "the page is read");
            assert!(!result.data.is_null(), "the page is not empty");
            let text = unsafe { CString::from_raw(result.data as *mut c_char) };
            let votes: serde_json::Value =
                serde_json::from_slice(text.as_bytes()).expect("the votes are JSON");
            assert_eq!(votes.as_array().map(Vec::len), Some(1));
            votes[0]["vote_poll_id"]
                .as_str()
                .expect("an id")
                .to_string()
        };

        let first = read_page(std::ptr::null());
        assert_eq!(first, Identifier::new([5; 32]).to_string(Encoding::Base58));
        let first = CString::new(first).expect("no NUL");
        assert_eq!(
            read_page(first.as_ptr()),
            Identifier::new([6; 32]).to_string(Encoding::Base58)
        );
        crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_start_after_that_is_not_an_id() {
        let handle = create_mock_sdk_handle();
        let voter = CString::new(Identifier::new([4; 32]).to_string(Encoding::Base58)).unwrap();
        let not_an_id = CString::new("abc").unwrap();
        unsafe {
            let result = dash_sdk_contested_resource_get_identity_votes(
                handle,
                voter.as_ptr(),
                10,
                not_an_id.as_ptr(),
                true,
            );
            assert!(!result.error.is_null());
            let message = CStr::from_ptr((*result.error).message).to_string_lossy();
            assert!(message.contains("start_after"), "{message}");
            assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }

    #[test]
    fn should_refuse_a_limit_that_would_wrap() {
        let handle = create_mock_sdk_handle();
        let voter = CString::new(Identifier::new([4; 32]).to_string(Encoding::Base58)).unwrap();
        unsafe {
            let result = dash_sdk_contested_resource_get_identity_votes(
                handle,
                voter.as_ptr(),
                u32::from(u16::MAX) + 2,
                std::ptr::null(),
                true,
            );
            assert!(!result.error.is_null());
            assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }
}
