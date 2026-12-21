use crate::runtime::BigStackRuntime;
use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::data_contract::group::accessors::v0::GroupV0Getters;
use dash_sdk::dpp::data_contract::group::Group;
use dash_sdk::dpp::data_contract::GroupContractPosition;
use dash_sdk::platform::{group_actions::GroupInfosQuery, FetchMany, Identifier};
use std::ffi::{c_char, c_void, CStr, CString};

/// Fetches the groups of a data contract, with a proof
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `contract_id` - Base58-encoded contract identifier
/// * `has_start_position` - Whether the page starts at `start_group_contract_position`;
///   `false` starts at the contract's first group
/// * `start_group_contract_position` - Position of the group the page starts at; read only
///   when `has_start_position` is `true`
/// * `start_group_contract_position_included` - Whether the group at
///   `start_group_contract_position` belongs to the page; read only when
///   `has_start_position` is `true`
/// * `limit` - Maximum number of groups to return; 0 lets Platform use its default
///
/// # Returns
/// * JSON array of groups in the order the SDK returns them (ascending position), or null
///   (no data and no error) if none was found. Each entry is
///   `{"group_contract_position": <number>, "required_power": <number>,
///   "members": [{"id": <base58>, "power": <number>}, ...]}`, the member and power fields as
///   `dash_sdk_group_get_info` writes them.
/// * Error message if operation fails
///
/// # Safety
/// - `sdk_handle` and `contract_id` must be valid, non-null pointers.
/// - `contract_id` must point to a NUL-terminated C string valid for the duration of the call.
/// - On success, returns a C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_group_get_infos(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    has_start_position: bool,
    start_group_contract_position: u16,
    start_group_contract_position_included: bool,
    limit: u16,
) -> DashSDKResult {
    match get_group_infos(
        sdk_handle,
        contract_id,
        has_start_position,
        start_group_contract_position,
        start_group_contract_position_included,
        limit,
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

fn get_group_infos(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    has_start_position: bool,
    start_group_contract_position: u16,
    start_group_contract_position_included: bool,
    limit: u16,
) -> Result<Option<String>, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    if contract_id.is_null() {
        return Err("Contract ID is null".to_string());
    }

    let rt = BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let contract_id_str = unsafe {
        CStr::from_ptr(contract_id)
            .to_str()
            .map_err(|e| format!("Invalid UTF-8 in contract ID: {}", e))?
    };
    let wrapper = unsafe { &*(sdk_handle as *const SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    rt.block_on(async move {
        let contract_id_bytes = bs58::decode(contract_id_str)
            .into_vec()
            .map_err(|e| format!("Failed to decode contract ID: {}", e))?;

        let contract_id: [u8; 32] = contract_id_bytes
            .try_into()
            .map_err(|_| "Contract ID must be exactly 32 bytes".to_string())?;

        let query = GroupInfosQuery {
            contract_id: Identifier::new(contract_id),
            start_group_contract_position: has_start_position.then_some((
                start_group_contract_position,
                start_group_contract_position_included,
            )),
            // 0 means "not set", as in the other query entry points: Platform
            // refuses an explicit limit of 0.
            limit: if limit == 0 { None } else { Some(limit) },
        };

        match Group::fetch_many(&sdk, query).await {
            Ok(groups) => {
                // `Groups` maps each position to an `Option<Group>`. The proof
                // parser fills every entry with `Some`, so nothing is skipped in
                // practice; a `None` the type allows names no group to report.
                let found: Vec<(&GroupContractPosition, &Group)> = groups
                    .iter()
                    .filter_map(|(position, group)| group.as_ref().map(|group| (position, group)))
                    .collect();
                if found.is_empty() {
                    return Ok(None);
                }
                Ok(Some(group_infos_json(found)))
            }
            Err(e) => Err(format!("Failed to fetch group infos: {}", e)),
        }
    })
}

/// The response JSON for [`dash_sdk_group_get_infos`]; see its "Returns".
fn group_infos_json<'a>(
    groups: impl IntoIterator<Item = (&'a GroupContractPosition, &'a Group)>,
) -> String {
    let entries = groups
        .into_iter()
        .map(|(position, group)| {
            let members = group
                .members()
                .iter()
                .map(|(id, power)| {
                    serde_json::json!({
                        "id": bs58::encode(id.as_bytes()).into_string(),
                        "power": power,
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({
                "group_contract_position": position,
                "required_power": group.required_power(),
                "members": members,
            })
        })
        .collect::<Vec<_>>();
    serde_json::Value::Array(entries).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash_sdk_error_free;
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use dash_sdk::dpp::data_contract::group::v0::GroupV0;
    use drive_proof_verifier::types::groups::Groups;
    use std::collections::BTreeMap;

    const CONTRACT_ID: [u8; 32] = [7; 32];

    fn base58(bytes: [u8; 32]) -> String {
        bs58::encode(bytes).into_string()
    }

    fn group(members: &[([u8; 32], u32)], required_power: u32) -> Group {
        Group::V0(GroupV0 {
            members: members
                .iter()
                .map(|(id, power)| (Identifier::new(*id), *power))
                .collect::<BTreeMap<_, _>>(),
            required_power,
        })
    }

    /// A mock SDK handle that answers `query` with `groups`.
    fn mock_sdk_answering(query: GroupInfosQuery, groups: Groups) -> *mut SDKHandle {
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        // Registering expectations is async, and the FFI entry point spins up
        // its own runtime and blocks on it, so this runtime must be gone by the
        // time it runs.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch_many::<GroupContractPosition, Group, _, Groups>(query, Some(groups))
                .await
                .expect("register the group infos expectation");
        });
        drop(setup_runtime);
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    unsafe fn json_of(result: DashSDKResult) -> serde_json::Value {
        assert!(result.error.is_null(), "the call must succeed");
        assert_eq!(result.data_type, DashSDKResultDataType::String);
        let json = CString::from_raw(result.data as *mut c_char)
            .into_string()
            .expect("utf-8 json");
        serde_json::from_str(&json).expect("valid json")
    }

    #[test]
    fn test_get_group_infos_null_handle() {
        let contract_id = CString::new(base58(CONTRACT_ID)).unwrap();
        unsafe {
            let result = dash_sdk_group_get_infos(
                std::ptr::null(),
                contract_id.as_ptr(),
                false,
                0,
                false,
                10,
            );
            assert!(!result.error.is_null());
            assert!(result.data.is_null());
            dash_sdk_error_free(result.error);
        }
    }

    #[test]
    fn should_refuse_a_null_contract_id_in_get_group_infos() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let result = dash_sdk_group_get_infos(handle, std::ptr::null(), false, 0, false, 10);
            assert!(!result.error.is_null());
            assert!(result.data.is_null());
            dash_sdk_error_free(result.error);
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_contract_id_that_is_not_32_base58_bytes() {
        let handle = create_mock_sdk_handle();
        for bad in ["not base58 0OIl", &base58(CONTRACT_ID)[..10]] {
            let contract_id = CString::new(bad).unwrap();
            unsafe {
                let result =
                    dash_sdk_group_get_infos(handle, contract_id.as_ptr(), false, 0, false, 10);
                assert!(!result.error.is_null(), "{bad:?} must be refused");
                assert!(result.data.is_null());
                dash_sdk_error_free(result.error);
            }
        }
        destroy_mock_sdk_handle(handle);
    }

    /// The contract id, the start position with its `included` flag and the
    /// limit all reach the query: the mock answers only the exact request.
    #[test]
    fn should_fetch_the_page_named_by_the_contract_start_position_and_limit() {
        let query = GroupInfosQuery {
            contract_id: Identifier::new(CONTRACT_ID),
            start_group_contract_position: Some((2, false)),
            limit: Some(5),
        };
        let groups: Groups = [(3, Some(group(&[([1; 32], 1)], 1)))].into_iter().collect();
        let handle = mock_sdk_answering(query, groups);
        let contract_id = CString::new(base58(CONTRACT_ID)).unwrap();
        unsafe {
            let json = json_of(dash_sdk_group_get_infos(
                handle,
                contract_id.as_ptr(),
                true,
                2,
                false,
                5,
            ));
            assert_eq!(json[0]["group_contract_position"], 3);
        }
        destroy_mock_sdk_handle(handle);
    }

    /// With no start position, the position and its flag are not read, and a
    /// limit of 0 is sent as no limit.
    #[test]
    fn should_ignore_the_start_position_when_none_is_given_and_send_a_zero_limit_as_unset() {
        let query = GroupInfosQuery {
            contract_id: Identifier::new(CONTRACT_ID),
            start_group_contract_position: None,
            limit: None,
        };
        let groups: Groups = [(0, Some(group(&[([1; 32], 1)], 1)))].into_iter().collect();
        let handle = mock_sdk_answering(query, groups);
        let contract_id = CString::new(base58(CONTRACT_ID)).unwrap();
        unsafe {
            let json = json_of(dash_sdk_group_get_infos(
                handle,
                contract_id.as_ptr(),
                false,
                9,
                true,
                0,
            ));
            assert_eq!(json[0]["group_contract_position"], 0);
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_return_no_data_and_no_error_when_the_contract_has_no_groups() {
        let query = GroupInfosQuery {
            contract_id: Identifier::new(CONTRACT_ID),
            start_group_contract_position: None,
            limit: None,
        };
        let handle = mock_sdk_answering(query, Groups::default());
        let contract_id = CString::new(base58(CONTRACT_ID)).unwrap();
        unsafe {
            let result = dash_sdk_group_get_infos(handle, contract_id.as_ptr(), false, 0, false, 0);
            assert!(result.error.is_null());
            assert!(result.data.is_null());
            assert_eq!(result.data_type, DashSDKResultDataType::NoData);
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_encode_group_infos_with_positions_members_and_powers() {
        let first = group(&[([1; 32], 2), ([2; 32], 3)], 5);
        let second = group(&[([3; 32], 7)], 7);
        let groups = [(0u16, &first), (4u16, &second)];

        let json = group_infos_json(groups.iter().map(|(position, group)| (position, *group)));
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");

        assert_eq!(
            parsed,
            serde_json::json!([
                {
                    "group_contract_position": 0,
                    "required_power": 5,
                    "members": [
                        {"id": base58([1; 32]), "power": 2},
                        {"id": base58([2; 32]), "power": 3},
                    ],
                },
                {
                    "group_contract_position": 4,
                    "required_power": 7,
                    "members": [{"id": base58([3; 32]), "power": 7}],
                },
            ])
        );
    }

    #[test]
    fn should_encode_a_group_with_no_members_as_an_empty_member_list() {
        let empty = group(&[], 1);
        let position: GroupContractPosition = 65_535;

        let json = group_infos_json([(&position, &empty)]);
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");

        assert_eq!(
            parsed,
            serde_json::json!([
                {"group_contract_position": 65_535, "required_power": 1, "members": []},
            ])
        );
    }
}
