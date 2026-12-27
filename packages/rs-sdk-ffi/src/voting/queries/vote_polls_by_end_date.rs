use crate::contested_resource::request_limit;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::serialization::JsonConvertible;
use dash_sdk::dpp::voting::vote_polls::VotePoll;
use dash_sdk::drive::query::VotePollsByEndDateDriveQuery;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::VotePollsGroupedByTimestamp;
use std::ffi::{c_void, CString};

/// Fetches vote polls by end date
///
/// To read the next page, move the time bound: pass the `timestamp` of the last entry as
/// `start_time_ms` (as `end_time_ms` when `ascending` is false). Keep that bound included and
/// skip the polls already read: `limit` counts polls, so a page can end between two polls with
/// the same end time, and excluding the bound would miss the rest of them. If a full page holds
/// a single end time, ask again with a larger `limit`. A node takes no more than its own
/// cap, 100 by default: polls beyond that with one end time can not be read this way. No offset
/// is offered: Platform can not prove a page with one.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `start_time_ms` - Start time in milliseconds (optional, 0 for no start time)
/// * `start_time_included` - Whether to include the start time
/// * `end_time_ms` - End time in milliseconds (optional, 0 for no end time)
/// * `end_time_included` - Whether to include the end time
/// * `limit` - Maximum number of vote polls to return, counted over all entries (optional, 0
///   for the default limit); above 65535 it is refused
/// * `ascending` - Whether to order results in ascending order
///
/// # Returns
/// * JSON array of the vote polls grouped by end date, or null when there is none:
///   `[{"timestamp": <end date ms>, "vote_polls": [<vote poll>, ...]}, ...]`. Each vote poll
///   is its canonical JSON, tagged with `$type`:
///   - a contested resource poll:
///     `{"$type": "contestedDocumentResourceVotePoll", "contractId": "<base58>",
///     "documentTypeName": "domain", "indexName": "parentNameAndLabel",
///     "indexValues": ["dash", "alice"]}`;
///   - a yes/no poll (protocol version 15), such as a decision proposal's:
///     `{"$type": "yesNoVotePoll", "purpose": {"$type": "decisionProposal",
///     "documentId": "<base58 proposal id>"}, "supermajorityNumerator": 60,
///     "supermajorityDenominator": 100, "minimumVotingPower": {"$type": "fractionOfTotal",
///     "numerator": 10, "denominator": 100, "rounding": "up"}}`.
/// * Error message if operation fails
///
/// # Safety
/// This function is unsafe because it handles raw pointers from C
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_voting_get_vote_polls_by_end_date(
    sdk_handle: *const SDKHandle,
    start_time_ms: u64,
    start_time_included: bool,
    end_time_ms: u64,
    end_time_included: bool,
    limit: u32,
    ascending: bool,
) -> DashSDKResult {
    let limit = match request_limit(limit) {
        Ok(limit) => limit,
        Err(error) => return DashSDKResult::error(error),
    };
    match get_vote_polls_by_end_date(
        sdk_handle,
        start_time_ms,
        start_time_included,
        end_time_ms,
        end_time_included,
        limit,
        ascending,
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

#[allow(clippy::too_many_arguments)]
fn get_vote_polls_by_end_date(
    sdk_handle: *const SDKHandle,
    start_time_ms: u64,
    start_time_included: bool,
    end_time_ms: u64,
    end_time_included: bool,
    limit: Option<u16>,
    ascending: bool,
) -> Result<Option<String>, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    rt.block_on(async move {
        let start_time_info = if start_time_ms > 0 {
            Some((start_time_ms, start_time_included))
        } else {
            None
        };

        let end_time_info = if end_time_ms > 0 {
            Some((end_time_ms, end_time_included))
        } else {
            None
        };

        let query = VotePollsByEndDateDriveQuery {
            start_time: start_time_info,
            end_time: end_time_info,
            limit,
            // A query with an offset can not be proved.
            offset: None,
            order_ascending: ascending,
        };

        match VotePoll::fetch_many(&sdk, query).await {
            Ok(vote_polls_grouped) => vote_polls_by_end_date_json(&vote_polls_grouped),
            Err(e) => Err(format!("Failed to fetch vote polls by end date: {}", e)),
        }
    })
}

/// The JSON `dash_sdk_voting_get_vote_polls_by_end_date` returns for `grouped`, `None` when
/// it holds no end date. Each poll is written whole, as its canonical JSON, so a yes/no poll
/// keeps its purpose (a decision proposal's names the proposal document) and its rule.
fn vote_polls_by_end_date_json(
    grouped: &VotePollsGroupedByTimestamp,
) -> Result<Option<String>, String> {
    if grouped.0.is_empty() {
        return Ok(None);
    }
    let groups = grouped
        .0
        .iter()
        .map(|(timestamp, vote_polls)| {
            let vote_polls = vote_polls
                .iter()
                .map(|vote_poll| {
                    vote_poll
                        .to_json()
                        .map_err(|e| format!("Failed to write vote poll {vote_poll} as JSON: {e}"))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(serde_json::json!({
                "timestamp": timestamp,
                "vote_polls": vote_polls,
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    serde_json::to_string(&groups)
        .map(Some)
        .map_err(|e| format!("Failed to serialize vote polls: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::create_mock_sdk_handle;
    use dash_sdk::dpp::platform_value::string_encoding::Encoding;
    use dash_sdk::dpp::platform_value::{Identifier, Value};
    use dash_sdk::dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dash_sdk::dpp::voting::vote_polls::yes_no_vote_poll::{
        VotingPowerRounding, YesNoMinimumVotingPower, YesNoVotePoll, YesNoVotePollPurpose,
    };

    #[test]
    fn test_get_vote_polls_by_end_date_null_handle() {
        unsafe {
            let result = dash_sdk_voting_get_vote_polls_by_end_date(
                std::ptr::null(),
                0,
                false,
                0,
                false,
                10,
                true,
            );
            assert!(!result.error.is_null());
        }
    }

    /// A yes/no poll keeps its purpose and rule, and a contested poll its index values, where
    /// each used to be written as its end date alone.
    #[test]
    fn should_write_each_vote_poll_whole_with_its_kind() {
        let proposal_id = Identifier::new([7; 32]);
        let contested =
            VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
                contract_id: Identifier::new([1; 32]),
                document_type_name: "domain".to_string(),
                index_name: "parentNameAndLabel".to_string(),
                index_values: vec![
                    Value::Text("dash".to_string()),
                    Value::Text("alice".to_string()),
                ],
            });
        let yes_no = VotePoll::YesNoVotePoll(YesNoVotePoll {
            purpose: YesNoVotePollPurpose::DecisionProposal {
                document_id: proposal_id,
            },
            supermajority_numerator: 60,
            supermajority_denominator: 100,
            minimum_voting_power: YesNoMinimumVotingPower::FractionOfTotal {
                numerator: 10,
                denominator: 100,
                rounding: VotingPowerRounding::Up,
            },
        });
        let grouped =
            VotePollsGroupedByTimestamp(vec![(1_000, vec![contested]), (2_000, vec![yes_no])]);

        let json: serde_json::Value = serde_json::from_str(
            &vote_polls_by_end_date_json(&grouped)
                .expect("serializes")
                .expect("not empty"),
        )
        .expect("JSON");
        assert_eq!(
            json,
            serde_json::json!([
                {
                    "timestamp": 1_000,
                    "vote_polls": [{
                        "$type": "contestedDocumentResourceVotePoll",
                        "contractId": Identifier::new([1; 32]).to_string(Encoding::Base58),
                        "documentTypeName": "domain",
                        "indexName": "parentNameAndLabel",
                        "indexValues": ["dash", "alice"],
                    }],
                },
                {
                    "timestamp": 2_000,
                    "vote_polls": [{
                        "$type": "yesNoVotePoll",
                        "purpose": {
                            "$type": "decisionProposal",
                            "documentId": proposal_id.to_string(Encoding::Base58),
                        },
                        "supermajorityNumerator": 60,
                        "supermajorityDenominator": 100,
                        "minimumVotingPower": {
                            "$type": "fractionOfTotal",
                            "numerator": 10,
                            "denominator": 100,
                            "rounding": "up",
                        },
                    }],
                },
            ])
        );
        assert_eq!(
            vote_polls_by_end_date_json(&VotePollsGroupedByTimestamp(vec![])),
            Ok(None)
        );
    }

    #[test]
    fn test_get_vote_polls_by_end_date() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let _result =
                dash_sdk_voting_get_vote_polls_by_end_date(handle, 0, false, 0, false, 10, true);
            // Result depends on mock implementation
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }

    fn contested_poll(label: &str) -> VotePoll {
        VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
            contract_id: Identifier::new([1; 32]),
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec![
                Value::Text("dash".to_string()),
                Value::Text(label.to_string()),
            ],
        })
    }

    /// Paging as documented: the last end time becomes the start, included. The first page ends
    /// between two polls with that end time, and the second still brings the other one. The mock
    /// answers only a query with exactly that bound.
    #[test]
    fn should_page_by_the_last_end_time_without_losing_a_poll() {
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        let first_page = vec![
            (10, vec![contested_poll("a")]),
            (20, vec![contested_poll("b")]),
        ];
        let second_page = vec![(20, vec![contested_poll("b"), contested_poll("c")])];
        // The export blocks on a runtime of its own, so this one must be gone first.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            for (start_time, page) in [(None, first_page), (Some((20, true)), second_page)] {
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many::<_, VotePoll, _, VotePollsGroupedByTimestamp>(
                        VotePollsByEndDateDriveQuery {
                            start_time,
                            end_time: None,
                            limit: Some(2),
                            offset: None,
                            order_ascending: true,
                        },
                        Some(VotePollsGroupedByTimestamp(page)),
                    )
                    .await
                    .expect("register the page");
            }
        });
        drop(setup_runtime);
        let handle = Box::into_raw(wrapper) as *mut SDKHandle;

        let mut start_time_ms = 0;
        let mut labels: Vec<String> = vec![];
        for _ in 0..2 {
            let result = unsafe {
                dash_sdk_voting_get_vote_polls_by_end_date(
                    handle,
                    start_time_ms,
                    true,
                    0,
                    true,
                    2,
                    true,
                )
            };
            assert!(result.error.is_null(), "the page is read");
            assert!(!result.data.is_null(), "the page is not empty");
            let text = unsafe { CString::from_raw(result.data as *mut std::ffi::c_char) };
            let groups: Vec<serde_json::Value> =
                serde_json::from_slice(text.as_bytes()).expect("the page is JSON");
            for group in &groups {
                start_time_ms = group["timestamp"].as_u64().expect("an end time");
                for poll in group["vote_polls"].as_array().expect("polls") {
                    let label = poll["indexValues"][1]
                        .as_str()
                        .expect("a label")
                        .to_string();
                    if !labels.contains(&label) {
                        labels.push(label);
                    }
                }
            }
        }
        assert_eq!(labels, ["a", "b", "c"]);
        crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_limit_that_would_wrap() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let result = dash_sdk_voting_get_vote_polls_by_end_date(
                handle,
                0,
                true,
                0,
                true,
                u32::from(u16::MAX) + 2,
                true,
            );
            assert!(!result.error.is_null());
            assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
            crate::dash_sdk_error_free(result.error);
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }
}
