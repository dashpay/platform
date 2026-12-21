//! Data contract history query operations

use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::DataContractHistory;
use serde::Serialize;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_uint};

use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Query for data contract history
#[derive(Debug, Clone)]
struct DataContractHistoryQuery {
    contract_id: Identifier,
    limit: Option<u32>,
    offset: Option<u32>,
    start_at_ms: u64,
    prove: bool,
}

impl DataContractHistoryQuery {
    /// The proved query for the C arguments of
    /// `dash_sdk_data_contract_fetch_history`.
    fn new(contract_id: Identifier, limit: c_uint, offset: c_uint, start_at_ms: u64) -> Self {
        Self {
            contract_id,
            limit: optional(limit),
            offset: optional(offset),
            start_at_ms,
            prove: true,
        }
    }
}

/// A C count argument as an optional request field: 0 leaves the field out
/// of the request, so Platform applies its default; any other value is sent
/// as it is.
fn optional(value: c_uint) -> Option<u32> {
    if value == 0 {
        None
    } else {
        Some(value)
    }
}

impl dash_sdk::platform::Query<dash_sdk::dapi_grpc::platform::v0::GetDataContractHistoryRequest>
    for DataContractHistoryQuery
{
    fn query(
        &self,
        settings: &dash_sdk::platform::QuerySettings<'_>,
    ) -> Result<dash_sdk::dapi_grpc::platform::v0::GetDataContractHistoryRequest, dash_sdk::Error>
    {
        use dash_sdk::dapi_grpc::platform::v0::get_data_contract_history_request::{
            GetDataContractHistoryRequestV0, Version,
        };

        Ok(
            dash_sdk::dapi_grpc::platform::v0::GetDataContractHistoryRequest {
                version: Some(Version::V0(GetDataContractHistoryRequestV0 {
                    id: self.contract_id.to_vec(),
                    limit: self.limit,
                    offset: self.offset,
                    start_at_ms: self.start_at_ms,
                    prove: self.prove || settings.prove,
                })),
            },
        )
    }
}

#[derive(Serialize)]
struct DataContractHistoryContractJson {
    id: String,
    owner_id: String,
}

#[derive(Serialize)]
struct DataContractHistoryEntryJson {
    time_ms: u64,
    version: u32,
    contract: DataContractHistoryContractJson,
}

#[derive(Serialize)]
struct DataContractHistoryJson {
    entries: Vec<DataContractHistoryEntryJson>,
}

/// Serialize a verified contract history as the JSON the FFI hands to
/// callers, one entry per stored version in the history's order (oldest
/// first).
///
/// The history is keyed by the time each version was stored, in
/// milliseconds since the Unix epoch; that key is the entry's `time_ms`.
fn data_contract_history_to_json(history: &DataContractHistory) -> Result<String, FFIError> {
    let entries = history
        .iter()
        .map(|(time_ms, contract)| DataContractHistoryEntryJson {
            time_ms: *time_ms,
            version: contract.version(),
            contract: DataContractHistoryContractJson {
                id: contract.id().to_string(Encoding::Base58),
                owner_id: contract.owner_id().to_string(Encoding::Base58),
            },
        })
        .collect();

    serde_json::to_string(&DataContractHistoryJson { entries }).map_err(|e| {
        FFIError::InternalError(format!("Failed to serialize data contract history: {}", e))
    })
}

/// Fetch the stored versions of a keep-history data contract, with proofs
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `contract_id`: Base58-encoded contract ID
/// - `limit`: The most entries to return, 1 to 10, taken from the newest
///   matching versions; 0 for Platform's default (10)
/// - `offset`: Must be 0: this read always asks for proofs, and Platform
///   refuses an offset on a proved read
/// - `start_at_ms`: Return only the versions stored after this time, in
///   milliseconds since the Unix epoch (exclusive); 0 for no time filter
///
/// # Returns
/// A JSON object, entries oldest first (an empty `entries` array is a
/// verified empty history, for example of a contract that does not keep
/// history):
/// `{"entries":[{"time_ms":…,"version":…,"contract":{"id":"…","owner_id":"…"}}]}`.
/// `time_ms` is when that version of the contract was stored, in
/// milliseconds since the Unix epoch; `version` is the contract's version;
/// `id` and `owner_id` are base58.
///
/// # Safety
/// - `sdk_handle` and `contract_id` must be valid, non-null pointers.
/// - `contract_id` must point to a NUL-terminated C string valid for the duration of the call.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_data_contract_fetch_history(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    limit: c_uint,
    offset: c_uint,
    start_at_ms: u64,
) -> DashSDKResult {
    if sdk_handle.is_null() || contract_id.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle or contract ID is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    let id_str = match CStr::from_ptr(contract_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let id = match Identifier::from_string(id_str, Encoding::Base58) {
        Ok(id) => id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid contract ID: {}", e),
            ))
        }
    };

    let result: Result<String, FFIError> = wrapper.runtime.block_on(async {
        let query = DataContractHistoryQuery::new(id, limit, offset, start_at_ms);

        let history = DataContractHistory::fetch(&wrapper.sdk, query)
            .await
            .map_err(FFIError::from)?
            .ok_or_else(|| {
                FFIError::InternalError("Data contract history not found".to_string())
            })?;

        data_contract_history_to_json(&history)
    });

    match result {
        Ok(json) => {
            let c_str = match CString::new(json) {
                Ok(s) => s,
                Err(e) => {
                    return DashSDKResult::error(
                        FFIError::InternalError(format!("Failed to create CString: {}", e)).into(),
                    )
                }
            };
            DashSDKResult::success_string(c_str.into_raw())
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dapi_grpc::platform::v0::get_data_contract_history_request::{
        GetDataContractHistoryRequestV0, Version,
    };
    use dash_sdk::dapi_grpc::platform::v0::GetDataContractHistoryRequest;
    use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dash_sdk::dpp::prelude::DataContract;
    use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::{Query, QuerySettings};
    use dash_sdk::RequestSettings;
    use std::collections::BTreeSet;

    /// The DPNS system contract at `version`, under an owner distinct from
    /// its id so a swapped `id` and `owner_id` cannot pass.
    fn contract_at_version(version: u32) -> DataContract {
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("DPNS contract");
        contract.set_owner_id(Identifier::new([7; 32]));
        contract.set_version(version);
        contract
    }

    fn keys(value: &serde_json::Value) -> BTreeSet<&str> {
        value
            .as_object()
            .expect("a JSON object")
            .keys()
            .map(String::as_str)
            .collect()
    }

    /// Each entry carries the time its version was stored (the history's
    /// key) and the version the contract itself holds, oldest first; no
    /// entry labels the time a block height.
    #[test]
    fn should_report_each_version_with_the_time_it_was_stored() {
        // Versions 2 and 5, so neither the position nor a count could pass
        // for the contract's own version.
        let stored = [
            (1_797_828_337_964u64, contract_at_version(2)),
            (1_797_828_660_060u64, contract_at_version(5)),
        ];
        let mut history = DataContractHistory::new();
        for (time_ms, contract) in &stored {
            history.insert(*time_ms, contract.clone());
        }

        let json: serde_json::Value = serde_json::from_str(
            &data_contract_history_to_json(&history).expect("history serializes"),
        )
        .expect("valid JSON");

        assert_eq!(keys(&json), BTreeSet::from(["entries"]));
        let entries = json["entries"].as_array().expect("an entries array");
        assert_eq!(entries.len(), stored.len());
        for (entry, (time_ms, contract)) in entries.iter().zip(&stored) {
            assert_eq!(
                keys(entry),
                BTreeSet::from(["time_ms", "version", "contract"]),
                "unexpected entry keys (no block_height): {entry}"
            );
            assert_eq!(entry["time_ms"].as_u64(), Some(*time_ms));
            assert_eq!(
                entry["version"].as_u64(),
                Some(u64::from(contract.version()))
            );
            assert_eq!(keys(&entry["contract"]), BTreeSet::from(["id", "owner_id"]));
            assert_eq!(
                entry["contract"]["id"].as_str(),
                Some(
                    bs58::encode(contract.id().as_bytes())
                        .into_string()
                        .as_str()
                )
            );
            assert_eq!(
                entry["contract"]["owner_id"].as_str(),
                Some(
                    bs58::encode(contract.owner_id().as_bytes())
                        .into_string()
                        .as_str()
                )
            );
        }
    }

    #[test]
    fn should_serialize_an_empty_history_as_no_entries() {
        assert_eq!(
            data_contract_history_to_json(&DataContractHistory::new()).expect("history serializes"),
            r#"{"entries":[]}"#
        );
    }

    /// A zero limit or offset is left out of the request, so Platform
    /// applies its default (for the limit, its maximum of 10); any other
    /// value is sent as it is. The request always asks for proofs.
    #[test]
    fn should_leave_a_zero_limit_and_offset_out_of_the_request() {
        let request_settings = RequestSettings::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::latest(),
            verified_protocol_version: 0,
            prove: false,
        };
        let id = Identifier::new([3; 32]);
        let start_at_ms = 1_797_828_337_964;
        let request_v0 = |limit: c_uint, offset: c_uint| -> GetDataContractHistoryRequestV0 {
            let request: GetDataContractHistoryRequest =
                DataContractHistoryQuery::new(id, limit, offset, start_at_ms)
                    .query(&settings)
                    .expect("query encodes");
            match request.version {
                Some(Version::V0(v0)) => v0,
                other => panic!("expected a V0 request, got {other:?}"),
            }
        };

        let platform_default = request_v0(0, 0);
        assert_eq!(platform_default.limit, None);
        assert_eq!(platform_default.offset, None);
        assert_eq!(platform_default.id, id.to_vec());
        assert_eq!(platform_default.start_at_ms, start_at_ms);
        assert!(platform_default.prove);

        let bounded = request_v0(5, 3);
        assert_eq!(bounded.limit, Some(5));
        assert_eq!(bounded.offset, Some(3));
    }
}
