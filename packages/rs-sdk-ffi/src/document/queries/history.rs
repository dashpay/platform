//! Document history query operations
//!
//! Reads the retained revisions of a document on a keep-history type
//! together with the authenticated lifecycle metadata: whether the document
//! is active, deleted, being erased, or absent, and how many revisions
//! remain.

use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::document_history::fetch_document_history_with_lifecycle;
use dash_sdk::platform::documents::document_history_query::{
    DocumentHistoryFilter, DocumentHistoryQuery,
};
use drive_proof_verifier::types::{DocumentHistory, DocumentHistoryState};
use serde::Serialize;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_uint};

use crate::document::document_to_json;
use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Which revisions of a document's history to read
///
/// Exactly one filter applies to a `dash_sdk_document_fetch_history`
/// call; the filter decides which of `time_ms` and `revision` are read.
/// The variants carry a `History` prefix because cbindgen exports them as
/// bare C constants.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashSDKDocumentHistoryFilter {
    /// Revisions written at or after `time_ms`, oldest first. Pass 0 for
    /// the first page of a document's whole history.
    HistoryStartAtTime = 0,
    /// Revisions after the complete cursor (`time_ms`, `revision`) of the
    /// last entry received, for the pages after the first.
    HistoryStartAfter = 1,
    /// Revisions from history sequence `revision` onwards.
    HistoryStartAtRevision = 2,
    /// Exactly the revision at history sequence `revision`; the limit must
    /// be one.
    HistoryRevision = 3,
}

#[derive(Serialize)]
struct DocumentHistoryEntryJson {
    time_ms: u64,
    revision: u64,
    document: serde_json::Value,
}

#[derive(Serialize)]
struct DocumentHistoryLifecycleJson {
    state: &'static str,
    remaining_revisions: u64,
    deleted_at_ms: u64,
    erasing_started_at_ms: u64,
    erasing_from_time_ms: u64,
    erasing_from_revision: u64,
}

#[derive(Serialize)]
struct DocumentHistoryJson {
    entries: Vec<DocumentHistoryEntryJson>,
    lifecycle: DocumentHistoryLifecycleJson,
}

/// Serialize a verified history page as the JSON the FFI hands to callers.
///
/// Documents are the canonical query-side shape every other document read
/// returns ([`document_to_json`]: every identifier, properties typed as
/// identifiers included, as a base58 string, `$formatVersion` present). A
/// history response always authenticates lifecycle metadata; a response
/// without it came from a legacy protocol and is refused rather than
/// reported as a document with no lifecycle.
fn document_history_to_json(history: DocumentHistory) -> Result<String, FFIError> {
    let mut entries = Vec::with_capacity(history.entries.len());
    for entry in history.entries {
        let document = document_to_json(&entry.document).map_err(|e| {
            FFIError::InternalError(format!("Failed to convert document to JSON: {}", e))
        })?;
        entries.push(DocumentHistoryEntryJson {
            time_ms: entry.time_ms,
            revision: entry.revision,
            document,
        });
    }

    let lifecycle = history.lifecycle.ok_or_else(|| {
        FFIError::InternalError(
            "history response did not authenticate lifecycle metadata".to_string(),
        )
    })?;

    let result = DocumentHistoryJson {
        entries,
        lifecycle: DocumentHistoryLifecycleJson {
            state: match lifecycle.state {
                DocumentHistoryState::Active => "ACTIVE",
                DocumentHistoryState::Deleted => "DELETED",
                DocumentHistoryState::Erasing => "ERASING",
                DocumentHistoryState::Absent => "ABSENT",
            },
            remaining_revisions: lifecycle.remaining_revisions,
            deleted_at_ms: lifecycle.times.deleted_at_ms,
            erasing_started_at_ms: lifecycle.times.erasing_started_at_ms,
            erasing_from_time_ms: lifecycle.times.erasing_from_time_ms,
            erasing_from_revision: lifecycle.times.erasing_from_revision,
        },
    };

    serde_json::to_string(&result)
        .map_err(|e| FFIError::InternalError(format!("Failed to serialize result: {}", e)))
}

/// Fetch a page of a document's revision history with its lifecycle state
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `contract_id`: Base58-encoded contract ID (resolved through the SDK's current context provider)
/// - `document_type`: Name of a keep-history document type in that contract
/// - `document_id`: Base58-encoded document ID
/// - `filter`: A `DashSDKDocumentHistoryFilter` value (0..=3); decides how `time_ms` and `revision` are used
/// - `time_ms`: Inclusive lower time bound (`StartAtTime`) or cursor time (`StartAfter`)
/// - `revision`: Cursor revision (`StartAfter`), first revision (`StartAtRevision`), or the revision (`Revision`)
/// - `limit`: Maximum number of entries, at most ten (0 for the default)
///
/// # Returns
/// A JSON object:
/// `{"entries":[{"time_ms":…,"revision":…,"document":{…}}],"lifecycle":{"state":"ACTIVE"|"DELETED"|"ERASING"|"ABSENT","remaining_revisions":…,"deleted_at_ms":…,"erasing_started_at_ms":…,"erasing_from_time_ms":…,"erasing_from_revision":…}}`.
/// Deletion time is set only while `DELETED` or `ERASING`; erase times and
/// the erase cursor are set only while `ERASING`. They are zero otherwise.
/// An absent document yields no entries and the `ABSENT` state.
/// The read needs the history layout of protocol version 15: a page served
/// from the earlier layout carries no lifecycle block and is refused.
///
/// # Safety
/// - `sdk_handle`, `contract_id`, `document_type`, and `document_id` must be valid, non-null pointers.
/// - The three strings must be NUL-terminated and valid for the duration of the call.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_fetch_history(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    document_type: *const c_char,
    document_id: *const c_char,
    filter: c_uint,
    time_ms: u64,
    revision: u64,
    limit: c_uint,
) -> DashSDKResult {
    if sdk_handle.is_null()
        || contract_id.is_null()
        || document_type.is_null()
        || document_id.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }

    let filter = match filter {
        0 => DocumentHistoryFilter::StartAtTime(time_ms),
        1 => DocumentHistoryFilter::StartAfter { time_ms, revision },
        2 => DocumentHistoryFilter::StartAtRevision(revision),
        3 => DocumentHistoryFilter::Revision(revision),
        _ => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "Unknown document history filter".to_string(),
            ));
        }
    };

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    let contract_id_str = match CStr::from_ptr(contract_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let document_type_str = match CStr::from_ptr(document_type).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let document_id_str = match CStr::from_ptr(document_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let result: Result<String, FFIError> = wrapper.runtime.block_on(async {
        let contract_id = Identifier::from_string(contract_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid contract ID: {e}")))?;

        let document_id = Identifier::from_string(document_id_str, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid document ID: {e}")))?;

        // Check the document type in a pre-flight lookup through the SDK's
        // current context provider. The fetch also uses it to verify the history.
        let data_contract = wrapper.data_contract(&contract_id)?;

        data_contract
            .document_type_for_name(document_type_str)
            .map_err(|e| FFIError::NotFound(format!("Document type not found: {}", e)))?;

        let query = DocumentHistoryQuery {
            data_contract_id: contract_id,
            document_type_name: document_type_str.to_string(),
            document_id,
            filter,
            limit: if limit == 0 { None } else { Some(limit) },
        };

        // The JSON always carries `lifecycle`, so never the protocol 14 fallback: below
        // protocol 15 the read is refused with the SDK's typed protocol error.
        let history = fetch_document_history_with_lifecycle(&wrapper.sdk, query, None)
            .await
            .map_err(FFIError::from)?
            .ok_or_else(|| {
                FFIError::InternalError("Document history response is missing".to_string())
            })?;

        document_history_to_json(history)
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
    use crate::test_utils::test_utils::*;
    use dash_sdk::dpp::document::{Document, DocumentV0};
    use dash_sdk::dpp::platform_value::Value;
    use drive_proof_verifier::types::{DocumentHistoryEntry, DocumentHistoryLifecycle};
    use std::collections::BTreeMap;
    use std::ptr;

    #[test]
    fn should_fetch_history_using_the_current_context_provider() {
        let contract = create_mock_data_contract();
        let contract_id = CString::new(contract.id().to_string(Encoding::Base58)).unwrap();
        let sdk_handle = create_mock_sdk_handle_with_current_contracts(vec![*contract]);
        let document_id =
            CString::new(Identifier::new([2; 32]).to_string(Encoding::Base58)).unwrap();
        let document_type = CString::new("missing_document_type").unwrap();

        let result = unsafe {
            dash_sdk_document_fetch_history(
                sdk_handle,
                contract_id.as_ptr(),
                document_type.as_ptr(),
                document_id.as_ptr(),
                DashSDKDocumentHistoryFilter::HistoryStartAtTime as c_uint,
                0,
                0,
                1,
            )
        };
        assert!(!result.error.is_null());
        let (code, message) = unsafe {
            let error = &*result.error;
            let details = (
                error.code,
                CStr::from_ptr(error.message).to_string_lossy().into_owned(),
            );
            crate::dash_sdk_error_free(result.error);
            details
        };
        destroy_mock_sdk_handle(sdk_handle);

        assert_eq!(code, DashSDKErrorCode::NotFound, "{message}");
        assert!(message.contains("Document type not found"), "{message}");
        assert!(message.contains("document type not found"), "{message}");
    }

    #[test]
    fn should_classify_invalid_history_limits_as_invalid_parameter() {
        let contract = create_mock_data_contract();
        let contract_id = CString::new(contract.id().to_string(Encoding::Base58)).unwrap();
        let sdk = create_mock_sdk_handle_with_current_contracts(vec![*contract]);
        let document_id =
            CString::new(Identifier::from([2; 32]).to_string(Encoding::Base58)).unwrap();
        let name = CString::new("testDoc").unwrap();
        let mut codes = Vec::new();
        for limit in [11, u16::MAX as u32 + 1, u32::MAX] {
            let result = unsafe {
                dash_sdk_document_fetch_history(
                    sdk,
                    contract_id.as_ptr(),
                    name.as_ptr(),
                    document_id.as_ptr(),
                    0,
                    0,
                    0,
                    limit,
                )
            };
            assert!(!result.error.is_null());
            unsafe {
                codes.push((*result.error).code);
                crate::dash_sdk_error_free(result.error);
            }
        }
        destroy_mock_sdk_handle(sdk);
        assert_eq!(codes, vec![DashSDKErrorCode::InvalidParameter; 3]);
    }

    const AUTHOR: [u8; 32] = [0x7a; 32];

    fn revision_document(revision: u64) -> Document {
        let mut properties = BTreeMap::new();
        properties.insert(
            "message".to_string(),
            Value::Text(format!("rev {revision}")),
        );
        // A property typed as an identifier, as Drive decodes it
        properties.insert("author".to_string(), Value::Identifier(AUTHOR));
        Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::from([2u8; 32]),
            owner_id: Identifier::from([1u8; 32]),
            properties,
            revision: Some(revision),
            created_at: None,
            updated_at: None,
            transferred_at: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
        })
    }

    #[test]
    fn should_reject_unknown_history_filter_without_fetching() {
        let sdk_handle = create_mock_sdk_handle();
        let contract_id = CString::new("invalid contract ID").unwrap();
        let document_type = CString::new("note").unwrap();
        let document_id = CString::new("invalid document ID").unwrap();

        for filter in [4, c_uint::MAX] {
            let result = unsafe {
                dash_sdk_document_fetch_history(
                    sdk_handle,
                    contract_id.as_ptr(),
                    document_type.as_ptr(),
                    document_id.as_ptr(),
                    filter,
                    0,
                    0,
                    0,
                )
            };
            assert!(!result.error.is_null());
            unsafe {
                let error = &*result.error;
                assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
                assert_eq!(
                    CStr::from_ptr(error.message).to_str().unwrap(),
                    "Unknown document history filter"
                );
                crate::dash_sdk_error_free(result.error);
            }
        }

        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn should_accept_named_history_filters_before_validating_contract_id() {
        let sdk_handle = create_mock_sdk_handle();
        let contract_id = CString::new("invalid contract ID").unwrap();
        let document_type = CString::new("note").unwrap();
        let document_id = CString::new("invalid document ID").unwrap();

        for filter in [
            DashSDKDocumentHistoryFilter::HistoryStartAtTime,
            DashSDKDocumentHistoryFilter::HistoryStartAfter,
            DashSDKDocumentHistoryFilter::HistoryStartAtRevision,
            DashSDKDocumentHistoryFilter::HistoryRevision,
        ] {
            let result = unsafe {
                dash_sdk_document_fetch_history(
                    sdk_handle,
                    contract_id.as_ptr(),
                    document_type.as_ptr(),
                    document_id.as_ptr(),
                    filter as c_uint,
                    123,
                    7,
                    1,
                )
            };
            assert!(!result.error.is_null());
            unsafe {
                let error = &*result.error;
                assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
                assert!(CStr::from_ptr(error.message)
                    .to_str()
                    .unwrap()
                    .starts_with("Invalid parameter: Invalid contract ID:"));
                crate::dash_sdk_error_free(result.error);
            }
        }

        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn should_classify_a_malformed_history_document_id_as_invalid_parameter() {
        let sdk_handle = create_mock_sdk_handle();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type = CString::new("note").unwrap();
        let document_id = CString::new("not-base58-0OIl").unwrap();

        let result = unsafe {
            dash_sdk_document_fetch_history(
                sdk_handle,
                contract_id.as_ptr(),
                document_type.as_ptr(),
                document_id.as_ptr(),
                DashSDKDocumentHistoryFilter::HistoryStartAtTime as c_uint,
                0,
                0,
                1,
            )
        };
        assert!(!result.error.is_null());
        unsafe {
            let error = &*result.error;
            assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
            assert!(CStr::from_ptr(error.message)
                .to_str()
                .unwrap()
                .starts_with("Invalid parameter: Invalid document ID:"));
            crate::dash_sdk_error_free(result.error);
        }
        destroy_mock_sdk_handle(sdk_handle);
    }

    #[test]
    fn test_fetch_history_with_null_parameters() {
        let sdk_handle = create_mock_sdk_handle();
        let contract_id = CString::new("GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec").unwrap();
        let document_type = CString::new("note").unwrap();
        let document_id = CString::new("4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF").unwrap();

        let null_cases: [(
            *const SDKHandle,
            *const c_char,
            *const c_char,
            *const c_char,
        ); 4] = [
            (
                ptr::null(),
                contract_id.as_ptr(),
                document_type.as_ptr(),
                document_id.as_ptr(),
            ),
            (
                sdk_handle,
                ptr::null(),
                document_type.as_ptr(),
                document_id.as_ptr(),
            ),
            (
                sdk_handle,
                contract_id.as_ptr(),
                ptr::null(),
                document_id.as_ptr(),
            ),
            (
                sdk_handle,
                contract_id.as_ptr(),
                document_type.as_ptr(),
                ptr::null(),
            ),
        ];

        for (handle, contract, doc_type, doc_id) in null_cases {
            let result = unsafe {
                dash_sdk_document_fetch_history(
                    handle,
                    contract,
                    doc_type,
                    doc_id,
                    DashSDKDocumentHistoryFilter::HistoryStartAtTime as c_uint,
                    0,
                    0,
                    0,
                )
            };
            assert!(!result.error.is_null());
            unsafe {
                let error = &*result.error;
                assert_eq!(error.code, DashSDKErrorCode::InvalidParameter);
                crate::dash_sdk_error_free(result.error);
            }
        }

        destroy_mock_sdk_handle(sdk_handle);
    }

    /// Two revisions written in one block keep their distinct cursors, the
    /// document is the canonical query-side shape, and every lifecycle time
    /// crosses the boundary exactly.
    #[test]
    fn test_history_json_keeps_cursors_lifecycle_and_canonical_documents() {
        use drive_proof_verifier::types::DocumentHistoryLifecycleTimes;

        let history = DocumentHistory {
            entries: (1..=2)
                .map(|revision| DocumentHistoryEntry {
                    time_ms: 1_700_000_000_000,
                    revision,
                    document: revision_document(revision),
                })
                .collect(),
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Erasing,
                remaining_revisions: 2,
                times: DocumentHistoryLifecycleTimes {
                    deleted_at_ms: 1_700_000_000_001,
                    erasing_started_at_ms: 1_700_000_000_002,
                    erasing_from_time_ms: 1_700_000_000_000,
                    erasing_from_revision: 2,
                },
            }),
        };

        let json: serde_json::Value =
            serde_json::from_str(&document_history_to_json(history).unwrap()).unwrap();

        let entries = json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0]["time_ms"],
            serde_json::json!(1_700_000_000_000u64)
        );
        assert_eq!(entries[0]["revision"], serde_json::json!(1));
        assert_eq!(entries[1]["revision"], serde_json::json!(2));
        assert_eq!(entries[1]["document"]["$revision"], serde_json::json!(2));
        assert_eq!(
            entries[1]["document"]["message"],
            serde_json::json!("rev 2")
        );
        assert!(entries[1]["document"]["$id"].is_string());
        assert!(entries[1]["document"]["$ownerId"].is_string());
        // A property typed as an identifier is base58, as `$id` is
        assert_eq!(
            entries[1]["document"]["author"],
            serde_json::json!(Identifier::from(AUTHOR).to_string(Encoding::Base58))
        );

        let lifecycle = &json["lifecycle"];
        assert_eq!(lifecycle["state"], serde_json::json!("ERASING"));
        assert_eq!(lifecycle["remaining_revisions"], serde_json::json!(2));
        assert_eq!(
            lifecycle["deleted_at_ms"],
            serde_json::json!(1_700_000_000_001u64)
        );
        assert_eq!(
            lifecycle["erasing_started_at_ms"],
            serde_json::json!(1_700_000_000_002u64)
        );
        assert_eq!(
            lifecycle["erasing_from_time_ms"],
            serde_json::json!(1_700_000_000_000u64)
        );
        assert_eq!(lifecycle["erasing_from_revision"], serde_json::json!(2));
    }

    /// An absent document reports the `ABSENT` state with no entries; a
    /// response without lifecycle metadata is a legacy response and refused.
    #[test]
    fn test_history_json_reports_absent_and_refuses_legacy_responses() {
        let absent = DocumentHistory {
            entries: vec![],
            lifecycle: Some(DocumentHistoryLifecycle {
                state: DocumentHistoryState::Absent,
                remaining_revisions: 0,
                times: Default::default(),
            }),
        };
        let json: serde_json::Value =
            serde_json::from_str(&document_history_to_json(absent).unwrap()).unwrap();
        assert_eq!(json["entries"].as_array().unwrap().len(), 0);
        assert_eq!(json["lifecycle"]["state"], serde_json::json!("ABSENT"));
        assert_eq!(
            json["lifecycle"]["remaining_revisions"],
            serde_json::json!(0)
        );
        assert_eq!(json["lifecycle"]["deleted_at_ms"], serde_json::json!(0));

        let legacy = DocumentHistory {
            entries: vec![],
            lifecycle: None,
        };
        assert!(document_history_to_json(legacy).is_err());
    }
}
