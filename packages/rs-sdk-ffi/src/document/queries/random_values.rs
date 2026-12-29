//! The values Platform draws for a document at random (`sys.random`)
//!
//! The block after the one that created the document writes them. Until then the document
//! lacks them: they are pending.

use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use serde_json::json;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::Arc;
use std::time::Duration;

use crate::document::document_to_json;
use crate::sdk::SDKWrapper;
use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// The document a call names, with its contract from the SDK's context provider
struct RequestedDocument<'a> {
    data_contract: Arc<DataContract>,
    document_type: &'a str,
    document_id: Identifier,
}

impl<'a> RequestedDocument<'a> {
    /// # Safety
    /// The pointers must be null or point to NUL-terminated C strings valid for `'a`.
    unsafe fn read(
        wrapper: &SDKWrapper,
        contract_id: *const c_char,
        document_type: *const c_char,
        document_id: *const c_char,
    ) -> Result<Self, FFIError> {
        let text = |pointer: *const c_char| -> Result<&'a str, FFIError> {
            if pointer.is_null() {
                return Err(FFIError::NullPointer);
            }
            Ok(CStr::from_ptr(pointer).to_str()?)
        };
        let contract_id = Identifier::from_string(text(contract_id)?, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid contract ID: {e}")))?;
        let document_type = text(document_type)?;
        let document_id = Identifier::from_string(text(document_id)?, Encoding::Base58)
            .map_err(|e| FFIError::InvalidParameter(format!("Invalid document ID: {e}")))?;
        Ok(Self {
            data_contract: wrapper.data_contract(&contract_id)?,
            document_type,
            document_id,
        })
    }
}

fn document_json(document: &Document) -> Result<serde_json::Value, FFIError> {
    document_to_json(document)
        .map_err(|e| FFIError::InternalError(format!("Failed to convert document to JSON: {e}")))
}

fn json_result(result: Result<serde_json::Value, FFIError>) -> DashSDKResult {
    let json = result.and_then(|json| {
        CString::new(json.to_string())
            .map_err(|e| FFIError::InternalError(format!("Failed to create CString: {e}")))
    });
    match json {
        Ok(json) => DashSDKResult::success_string(json.into_raw()),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

fn null_sdk_handle() -> DashSDKResult {
    DashSDKResult::error(DashSDKError::new(
        DashSDKErrorCode::InvalidParameter,
        "SDK handle is null".to_string(),
    ))
}

/// Fetch a document with the values Platform draws for it at random (`sys.random`), as soon
/// as they can be known, which is before the next block writes them.
///
/// Values given early hold once the next block is committed, which writes the same ones into the
/// document, or none at all where it cannot. Do not present them as final before that: fetch the
/// document again once that block is there and compare it.
///
/// Call it as soon as the state transition that creates the document was executed: asked later
/// about one that lost its values, it can only tell if the document says when it was created
/// (`$createdAt` or `$createdAtBlockHeight`). It blocks for
/// `timeout_ms` at most and then fails with the code `Timeout`: the document does not exist,
/// for example. It fails with the code `RandomValuesNotWritten` when the document lost its
/// values: it still waits in a state later than that of the block that created it. It also
/// fails when the values are not written yet and the network runs a protocol version newer
/// than this SDK knows; fetch the document again after the next block.
///
/// # Returns
/// The document as a JSON object, in the shape every document read returns.
///
/// # Safety
/// - `sdk_handle`, `contract_id`, `document_type`, and `document_id` must be valid, non-null pointers.
/// - The three strings must be NUL-terminated and valid for the duration of the call. The two ids are base58.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_wait_for_random_values(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    document_type: *const c_char,
    document_id: *const c_char,
    timeout_ms: u64,
) -> DashSDKResult {
    if sdk_handle.is_null() {
        return null_sdk_handle();
    }
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let requested = match RequestedDocument::read(wrapper, contract_id, document_type, document_id)
    {
        Ok(requested) => requested,
        Err(e) => return DashSDKResult::error(e.into()),
    };
    json_result(wrapper.runtime.block_on(async {
        let document = wrapper
            .sdk
            .wait_for_random_values(
                requested.data_contract,
                requested.document_type,
                requested.document_id,
                Duration::from_millis(timeout_ms),
                None,
            )
            .await?;
        document_json(&document)
    }))
}

/// Fetch a document together with the names of its properties whose values Platform still has
/// to draw at random (`sys.random`)
///
/// The document lacks these properties until the block after the one that created it writes
/// them; one that lacks them later has lost them. `dash_sdk_document_wait_for_random_values`
/// gives them earlier.
///
/// # Returns
/// A JSON object: `{"document":{…},"pending":["rarity"]}`. `document` is null and `pending`
/// empty if the document does not exist.
///
/// # Safety
/// - `sdk_handle`, `contract_id`, `document_type`, and `document_id` must be valid, non-null pointers.
/// - The three strings must be NUL-terminated and valid for the duration of the call. The two ids are base58.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_fetch_pending_random_values(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    document_type: *const c_char,
    document_id: *const c_char,
) -> DashSDKResult {
    if sdk_handle.is_null() {
        return null_sdk_handle();
    }
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let requested = match RequestedDocument::read(wrapper, contract_id, document_type, document_id)
    {
        Ok(requested) => requested,
        Err(e) => return DashSDKResult::error(e.into()),
    };
    json_result(wrapper.runtime.block_on(async {
        let fetched = wrapper
            .sdk
            .fetch_document_with_pending_random_values(
                requested.data_contract,
                requested.document_type,
                requested.document_id,
                None,
            )
            .await?;
        let (document, pending) = match fetched {
            Some((document, pending)) => (document_json(&document)?, pending),
            None => (serde_json::Value::Null, vec![]),
        };
        Ok(json!({ "document": document, "pending": pending }))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::*;
    use dash_sdk::dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dash_sdk::dpp::document::DocumentV0;
    use dash_sdk::dpp::platform_value::{platform_value, Value};
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::DocumentQuery;
    use std::ptr;

    const CARD: [u8; 32] = [3; 32];

    fn contract() -> DataContract {
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from([1; 32]),
                "version": 1u32,
                "documentSchemas": { "card": {
                    "type": "object",
                    "properties": { "rarity": {
                        "type": "u8", "minimum": 1, "maximum": 100, "position": 0,
                        "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                    } },
                    "additionalProperties": false
                } }
            }),
            false,
            PlatformVersion::latest(),
        )
        .expect("the contract")
    }

    fn card(rarity: Option<u8>) -> Document {
        Document::V0(DocumentV0 {
            id: Identifier::from(CARD),
            owner_id: Identifier::from([1; 32]),
            properties: rarity
                .map(|rarity| ("rarity".to_string(), Value::U8(rarity)))
                .into_iter()
                .collect(),
            ..Default::default()
        })
    }

    /// An SDK whose network answers a fetch of the card with `document`.
    fn sdk_answering(document: Option<Document>) -> *mut SDKHandle {
        let sdk = create_mock_sdk_handle_with_current_contracts(vec![contract()]);
        let query = DocumentQuery::new(contract(), "card")
            .expect("the query")
            .with_document_id(&Identifier::from(CARD));
        // The calls under test block on a runtime of their own
        tokio::runtime::Runtime::new()
            .expect("a runtime")
            .block_on(async {
                let wrapper = unsafe { &mut *(sdk as *mut SDKWrapper) };
                let mut mock = wrapper.sdk.mock();
                mock.expect_fetch(query, document)
                    .await
                    .expect("the answer");
            });
        sdk
    }

    fn base58(id: [u8; 32]) -> CString {
        CString::new(Identifier::from(id).to_string(Encoding::Base58)).expect("no NUL")
    }

    unsafe fn outcome(
        result: DashSDKResult,
    ) -> Result<serde_json::Value, (DashSDKErrorCode, String)> {
        if !result.error.is_null() {
            let error = &*result.error;
            let message = CStr::from_ptr(error.message).to_string_lossy().into_owned();
            let details = (error.code, message);
            crate::dash_sdk_error_free(result.error);
            return Err(details);
        }
        let json = CStr::from_ptr(result.data as *const c_char).to_string_lossy();
        let value = serde_json::from_str(&json).expect("JSON");
        crate::dash_sdk_string_free(result.data as *mut c_char);
        Ok(value)
    }

    fn pending(document: Option<Document>) -> serde_json::Value {
        let sdk = sdk_answering(document);
        let (contract_id, card_id) = (base58([9; 32]), base58(CARD));
        let result = unsafe {
            outcome(dash_sdk_document_fetch_pending_random_values(
                sdk,
                contract_id.as_ptr(),
                c"card".as_ptr(),
                card_id.as_ptr(),
            ))
        };
        destroy_mock_sdk_handle(sdk);
        result.expect("an answer")
    }

    #[test]
    fn should_name_the_values_that_are_still_to_be_drawn() {
        let answer = pending(Some(card(None)));
        assert_eq!(answer["pending"], json!(["rarity"]));
        let id = Identifier::from(CARD).to_string(Encoding::Base58);
        assert_eq!(answer["document"]["$id"], json!(id));
        assert_eq!(answer["document"].get("rarity"), None);
    }

    #[test]
    fn should_name_nothing_once_the_values_are_written() {
        let answer = pending(Some(card(Some(42))));
        assert_eq!(answer["pending"], json!([]));
        assert_eq!(answer["document"]["rarity"], json!(42));
    }

    #[test]
    fn should_give_null_for_a_document_that_does_not_exist() {
        let absent = json!({ "document": null, "pending": [] });
        assert_eq!(pending(None), absent);
    }

    fn wait(
        document: Option<Document>,
        timeout_ms: u64,
    ) -> Result<serde_json::Value, (DashSDKErrorCode, String)> {
        let sdk = sdk_answering(document);
        let (contract_id, card_id) = (base58([9; 32]), base58(CARD));
        let result = unsafe {
            outcome(dash_sdk_document_wait_for_random_values(
                sdk,
                contract_id.as_ptr(),
                c"card".as_ptr(),
                card_id.as_ptr(),
                timeout_ms,
            ))
        };
        destroy_mock_sdk_handle(sdk);
        result
    }

    #[test]
    fn should_give_the_document_with_its_values() {
        let document = wait(Some(card(Some(42))), 60_000).expect("the document");
        assert_eq!(document["rarity"], json!(42));
    }

    #[test]
    fn should_report_a_wait_that_takes_too_long_as_a_timeout() {
        let (code, message) = wait(None, 50).expect_err("no document");
        assert_eq!(code, DashSDKErrorCode::Timeout, "{message}");
    }

    #[test]
    fn should_refuse_what_names_no_document() {
        let sdk = create_mock_sdk_handle_with_current_contracts(vec![contract()]);
        let (contract_id, card_id) = (base58([9; 32]), base58(CARD));
        let (contract_id, card_id) = (contract_id.as_ptr(), card_id.as_ptr());
        let (card, not_base58) = (c"card".as_ptr(), c"0OIl".as_ptr());
        let requests = [
            (
                ptr::null(),
                contract_id,
                card,
                card_id,
                "SDK handle is null",
            ),
            (sdk as *const _, ptr::null(), card, card_id, "Null pointer"),
            (
                sdk as *const _,
                contract_id,
                ptr::null(),
                card_id,
                "Null pointer",
            ),
            (
                sdk as *const _,
                contract_id,
                card,
                ptr::null(),
                "Null pointer",
            ),
            (
                sdk as *const _,
                not_base58,
                card,
                card_id,
                "Invalid contract ID",
            ),
            (
                sdk as *const _,
                contract_id,
                card,
                not_base58,
                "Invalid document ID",
            ),
        ];
        for (sdk, contract_id, document_type, document_id, expected) in requests {
            let answers = unsafe {
                [
                    outcome(dash_sdk_document_fetch_pending_random_values(
                        sdk,
                        contract_id,
                        document_type,
                        document_id,
                    )),
                    outcome(dash_sdk_document_wait_for_random_values(
                        sdk,
                        contract_id,
                        document_type,
                        document_id,
                        50,
                    )),
                ]
            };
            for answer in answers {
                let (code, message) = answer.expect_err(expected);
                assert_eq!(code, DashSDKErrorCode::InvalidParameter, "{message}");
                assert!(message.contains(expected), "{message}");
            }
        }
        destroy_mock_sdk_handle(sdk);
    }
}
