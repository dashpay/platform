//! Document search operations

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use dash_sdk::dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::Value;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::{DocumentQuery, FetchMany};
use drive_proof_verifier::types::Documents;
use serde::{Deserialize, Serialize};
use serde_json;

use crate::document::document_to_json;
use crate::sdk::SDKWrapper;
use crate::types::{DataContractHandle, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Document search parameters
#[repr(C)]
pub struct DashSDKDocumentSearchParams {
    /// Data contract handle
    pub data_contract_handle: *const DataContractHandle,
    /// Document type name
    pub document_type: *const c_char,
    /// JSON string of where clauses (optional)
    pub where_json: *const c_char,
    /// JSON string of order by clauses (optional)
    pub order_by_json: *const c_char,
    /// Limit number of results (0 = default)
    pub limit: u32,
    /// Not implemented: any value above 0 is refused. Page with
    /// `start_after` instead.
    pub start_at: u32,
    /// Base58 id of the last document of the previous page (optional). The
    /// page starts after that document in the query's index order, so a
    /// page can resume inside a run of documents that share the ordered
    /// field's value. Null for the first page.
    ///
    /// Drive places the cursor at that document's current stored values. If
    /// the document changes on an ordered field between pages, the next page
    /// starts from its new position, without an error: moved forward, it
    /// skips the documents in between; moved back, it repeats documents
    /// already returned. If it is deleted, the search fails with "startAfter
    /// document not found". Order by a field that never changes and that the
    /// index supports, such as `$createdAt`, or restart from the first page
    /// when the cursor is gone.
    pub start_after: *const c_char,
}

/// JSON representation of a where clause
#[derive(Debug, Deserialize)]
struct WhereClauseJson {
    field: String,
    operator: String,
    value: serde_json::Value,
}

/// JSON representation of an order by clause
#[derive(Debug, Deserialize)]
struct OrderByClauseJson {
    field: String,
    ascending: bool,
}

/// Result containing serialized documents
#[derive(Debug, Serialize)]
struct DocumentSearchResult {
    documents: Vec<serde_json::Value>,
    total_count: usize,
}

/// Parse where operator from string
fn parse_where_operator(op: &str) -> Result<WhereOperator, FFIError> {
    match op {
        "=" | "==" | "equal" => Ok(WhereOperator::Equal),
        ">" | "gt" => Ok(WhereOperator::GreaterThan),
        ">=" | "gte" => Ok(WhereOperator::GreaterThanOrEquals),
        "<" | "lt" => Ok(WhereOperator::LessThan),
        "<=" | "lte" => Ok(WhereOperator::LessThanOrEquals),
        "in" => Ok(WhereOperator::In),
        "startsWith" => Ok(WhereOperator::StartsWith),
        // The elements of a typed array an index keys (protocol version 14)
        "contains" => Ok(WhereOperator::Contains),
        "containsAny" => Ok(WhereOperator::ContainsAny),
        "elementMatch" => Err(FFIError::InternalError(format!(
            "Operator '{}' is not supported",
            op
        ))),
        _ => Err(FFIError::InternalError(format!(
            "Unknown where operator: {}",
            op
        ))),
    }
}

/// Convert JSON value to platform value
#[allow(clippy::result_large_err)]
fn json_to_platform_value(json: serde_json::Value) -> Result<Value, FFIError> {
    match json {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Bool(b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::I64(i))
            } else if let Some(u) = n.as_u64() {
                Ok(Value::U64(u))
            } else if let Some(f) = n.as_f64() {
                // Platform value doesn't support float, convert to string
                Ok(Value::Float(f))
            } else {
                Err(FFIError::InternalError("Invalid number value".to_string()))
            }
        }
        serde_json::Value::String(s) => Ok(Value::Text(s)),
        serde_json::Value::Array(arr) => {
            let values: Result<Vec<Value>, _> =
                arr.into_iter().map(json_to_platform_value).collect();
            Ok(Value::Array(values?))
        }
        serde_json::Value::Object(map) => {
            let mut pairs = Vec::new();
            for (k, v) in map {
                pairs.push((Value::Text(k), json_to_platform_value(v)?));
            }
            Ok(Value::Map(pairs))
        }
    }
}

/// A search page as the JSON [`dash_sdk_document_search`] returns: the
/// documents found, each in the shape [`document_to_json`] gives (every
/// identifier, properties typed as identifiers included, as a base58
/// string), and `total_count`.
fn documents_to_json(documents: &Documents) -> Result<String, FFIError> {
    let mut json_documents = Vec::new();
    for document in documents.values().flatten() {
        let json_value = document_to_json(document).map_err(|e| {
            FFIError::InternalError(format!("Failed to convert document to JSON: {}", e))
        })?;
        json_documents.push(json_value);
    }

    let result = DocumentSearchResult {
        documents: json_documents,
        total_count: documents.len(),
    };

    serde_json::to_string(&result)
        .map_err(|e| FFIError::InternalError(format!("Failed to serialize result: {}", e)))
}

/// Search for documents
///
/// # Safety
/// - `sdk_handle` and `params` must be valid, non-null pointers.
/// - All C string pointers inside `params` must point to NUL-terminated strings and remain valid for the duration of the call; optional strings may be null.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_search(
    sdk_handle: *const SDKHandle,
    params: *const DashSDKDocumentSearchParams,
) -> DashSDKResult {
    if sdk_handle.is_null() || params.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle or params is null".to_string(),
        ));
    }

    let params = &*params;

    if params.data_contract_handle.is_null() || params.document_type.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Data contract handle or document type is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let data_contract = &*(params.data_contract_handle as *const DataContract);

    // Parse document type
    let document_type_str = match CStr::from_ptr(params.document_type).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let result: Result<String, FFIError> = wrapper.runtime.block_on(async {
        // Create the base query
        let mut query = DocumentQuery::new(data_contract.clone(), document_type_str)
            .map_err(|e| FFIError::InternalError(format!("Failed to create query: {}", e)))?;

        // Parse and add where clauses if provided
        if !params.where_json.is_null() {
            let where_json_str = CStr::from_ptr(params.where_json)
                .to_str()
                .map_err(FFIError::from)?;

            if !where_json_str.is_empty() {
                let where_clauses: Vec<WhereClauseJson> = serde_json::from_str(where_json_str)
                    .map_err(|e| FFIError::InternalError(format!("Invalid where JSON: {}", e)))?;

                for clause in where_clauses {
                    let operator = parse_where_operator(&clause.operator)?;
                    let value = json_to_platform_value(clause.value)?;

                    query = query.with_where(WhereClause {
                        field: clause.field,
                        operator,
                        value,
                    });
                }
            }
        }

        // Parse and add order by clauses if provided
        if !params.order_by_json.is_null() {
            let order_json_str = CStr::from_ptr(params.order_by_json)
                .to_str()
                .map_err(FFIError::from)?;

            if !order_json_str.is_empty() {
                let order_clauses: Vec<OrderByClauseJson> = serde_json::from_str(order_json_str)
                    .map_err(|e| {
                        FFIError::InternalError(format!("Invalid order by JSON: {}", e))
                    })?;

                for clause in order_clauses {
                    query = query.with_order_by(OrderClause {
                        field: clause.field,
                        ascending: clause.ascending,
                    });
                }
            }
        }

        // Set limit if provided
        if params.limit > 0 {
            query.limit = params.limit;
        }

        if params.start_at > 0 {
            return Err(FFIError::InvalidParameter(
                "start_at pagination is not yet implemented. Use start_after with the last \
                 document id of the previous page instead."
                    .to_string(),
            ));
        }

        if !params.start_after.is_null() {
            let start_after_str = CStr::from_ptr(params.start_after)
                .to_str()
                .map_err(FFIError::from)?;
            let start_after =
                Identifier::from_string(start_after_str, Encoding::Base58).map_err(|e| {
                    FFIError::InvalidParameter(format!("Invalid start_after id: {}", e))
                })?;
            query.start = Some(Start::StartAfter(start_after.to_vec()));
        }

        // Execute the query
        let documents = Document::fetch_many(&wrapper.sdk, query)
            .await
            .map_err(|e| FFIError::InternalError(format!("Failed to fetch documents: {}", e)))?;

        documents_to_json(&documents)
    });

    match result {
        Ok(json) => {
            let c_str = match CString::new(json) {
                Ok(s) => s,
                Err(e) => {
                    return DashSDKResult::error(DashSDKError::new(
                        DashSDKErrorCode::InternalError,
                        format!("Failed to create CString: {}", e),
                    ))
                }
            };
            DashSDKResult::success_string(c_str.into_raw())
        }
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    //! The `start_after` cursor of [`dash_sdk_document_search`], run against
    //! a mock SDK: the mock answers only the exact query it was given, so a
    //! call that succeeds sent that query.

    use super::*;
    use crate::document::queries::sum::tests::{document_history_contract, json_of, DOCUMENT_TYPE};
    use crate::test_utils::test_utils::destroy_mock_sdk_handle;
    use crate::{dash_sdk_data_contract_destroy, dash_sdk_error_free};
    use dash_sdk::dpp::document::DocumentV0;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::SdkBuilder;
    use std::collections::BTreeMap;
    use std::ptr;

    /// The id the tests page after.
    const LAST_ID: [u8; 32] = [0x42; 32];

    /// A mock SDK handle that answers `query` with no documents.
    fn mock_sdk_expecting(query: DocumentQuery) -> *mut SDKHandle {
        let mut wrapper = SDKWrapper::new_mock();
        wrapper.sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("mock SDK");

        // Registering expectations is async, and the FFI entry point spins
        // up its own runtime and blocks on it, so this runtime must be gone
        // by the time it runs.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch_many::<_, Document, _, Documents>(query, Some(Documents::default()))
                .await
                .expect("register the search expectation");
        });
        drop(setup_runtime);

        Box::into_raw(Box::new(wrapper)) as *mut SDKHandle
    }

    /// Calls [`dash_sdk_document_search`] for the document history
    /// contract's `priceUpdate` type with limit 100 and the given cursors,
    /// destroying both handles.
    fn search(
        sdk_handle: *mut SDKHandle,
        start_at: u32,
        start_after: Option<&str>,
    ) -> DashSDKResult {
        let contract_handle =
            Box::into_raw(Box::new(document_history_contract())) as *mut DataContractHandle;
        let document_type = CString::new(DOCUMENT_TYPE).expect("no NUL");
        let start_after = start_after.map(|id| CString::new(id).expect("no NUL"));
        let params = DashSDKDocumentSearchParams {
            data_contract_handle: contract_handle,
            document_type: document_type.as_ptr(),
            where_json: ptr::null(),
            order_by_json: ptr::null(),
            limit: 100,
            start_at,
            start_after: start_after.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
        };
        let result = unsafe { dash_sdk_document_search(sdk_handle, &params) };
        unsafe { dash_sdk_data_contract_destroy(contract_handle) };
        destroy_mock_sdk_handle(sdk_handle);
        result
    }

    /// The message of a failed call, freeing the error.
    fn error_of(result: DashSDKResult) -> (DashSDKErrorCode, String) {
        assert!(result.data.is_null(), "the call must fail");
        assert!(!result.error.is_null(), "a failed call carries an error");
        unsafe {
            let code = (*result.error).code;
            let message = CStr::from_ptr((*result.error).message)
                .to_string_lossy()
                .into_owned();
            dash_sdk_error_free(result.error);
            (code, message)
        }
    }

    fn query_with_start(start: Option<Start>) -> DocumentQuery {
        let mut query =
            DocumentQuery::new(document_history_contract(), DOCUMENT_TYPE).expect("query");
        query.limit = 100;
        query.start = start;
        query
    }

    #[test]
    fn should_send_start_after_as_the_query_cursor() {
        let sdk = mock_sdk_expecting(query_with_start(Some(Start::StartAfter(LAST_ID.to_vec()))));
        let last_id = bs58::encode(LAST_ID).into_string();

        let json = unsafe { json_of(search(sdk, 0, Some(&last_id))) };

        assert_eq!(
            json,
            serde_json::json!({ "documents": [], "total_count": 0 })
        );
    }

    #[test]
    fn should_send_no_cursor_when_start_after_is_null() {
        let sdk = mock_sdk_expecting(query_with_start(None));

        let json = unsafe { json_of(search(sdk, 0, None)) };

        assert_eq!(
            json,
            serde_json::json!({ "documents": [], "total_count": 0 })
        );
    }

    #[test]
    fn should_refuse_a_start_after_that_is_not_a_base58_id() {
        let sdk = mock_sdk_expecting(query_with_start(None));

        let (code, message) = error_of(search(sdk, 0, Some("not-an-id")));

        assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
        assert!(message.contains("Invalid start_after id"), "{message}");
    }

    #[test]
    fn should_refuse_start_at_and_point_to_start_after() {
        let sdk = mock_sdk_expecting(query_with_start(None));
        let last_id = bs58::encode(LAST_ID).into_string();

        let (code, message) = error_of(search(sdk, 1, Some(&last_id)));

        assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
        assert!(message.contains("Use start_after"), "{message}");
    }

    /// A Keyword Search `contractKeywords` document as Drive decodes it:
    /// `contractId` is typed as an identifier, so it holds
    /// `Value::Identifier`.
    fn keyword_document(id: [u8; 32], contract_id: [u8; 32]) -> Document {
        let mut properties = BTreeMap::new();
        properties.insert("contractId".to_string(), Value::Identifier(contract_id));
        properties.insert("keyword".to_string(), Value::Text("qaios".to_string()));
        Document::V0(DocumentV0 {
            id: Identifier::from(id),
            owner_id: Identifier::from([0x01; 32]),
            properties,
            ..Default::default()
        })
    }

    /// The page writes a property typed as an identifier in base58, as it
    /// writes `$id`, so the caller can pass it back as an id (a keyword
    /// match's `contractId` to a contract fetch). The value form of a
    /// document wrote it in base64, which no id argument accepts.
    #[test]
    fn should_return_identifier_properties_in_base58_like_the_document_id() {
        const CONTRACT: [u8; 32] = [0x33; 32];
        let mut documents = Documents::default();
        documents.insert(
            Identifier::from([0x0a; 32]),
            Some(keyword_document([0x0a; 32], CONTRACT)),
        );
        documents.insert(Identifier::from([0x0b; 32]), None);

        let json: serde_json::Value =
            serde_json::from_str(&documents_to_json(&documents).expect("the page converts"))
                .expect("the page is JSON");

        let found = json["documents"].as_array().expect("a documents array");
        assert_eq!(found.len(), 1, "an absent entry writes no document");
        assert_eq!(
            found[0]["contractId"],
            serde_json::json!(bs58::encode(CONTRACT).into_string())
        );
        assert_eq!(
            found[0]["$id"],
            serde_json::json!(bs58::encode([0x0a; 32]).into_string())
        );
        assert_eq!(found[0]["keyword"], serde_json::json!("qaios"));
        assert_eq!(json["total_count"], serde_json::json!(2));
    }
}
