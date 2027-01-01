//! Action fees (protocol version 14): what a document transition agrees to pay its document
//! type's `actionFees`, as a host states it, and the quote a host shows before it does.
//!
//! What agreeing means, and every check of it, is DPP's ([`DocumentActionFeeAgreement`]); this
//! module only carries it: as the C struct [`DashSDKDocumentActionFeeAgreement`] the single
//! document calls take, and as the JSON [`DocumentActionFeeAgreementJson`] of the batch items
//! and of [`dash_sdk_document_action_fee_quote`].

use std::ffi::CStr;
use std::os::raw::c_char;

use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::{
    AgreedFeeMultiplier, DocumentActionFeeAgreement, DocumentActionFeeQuote,
};
use dash_sdk::dpp::data_contract::document_type::DocumentTypeRef;
use dash_sdk::dpp::fee::Credits;
use dash_sdk::dpp::prelude::FeeMultiplier;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionType;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::data_contract::{deserialize_contract, document_type_named, json_value_result};
use crate::sdk::SDKWrapper;
use crate::types::{DashSDKDocumentActionFeeAgreement, SDKHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// The fee multiplier an agreement to a fee priced by it names, in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgreedFeeMultiplierJson {
    /// The multiplier the fee shown was priced with, in permille.
    pub known_permille: FeeMultiplier,
    /// How far above it the executing epoch's may be, in percent of it.
    pub increase_tolerance_percent: u16,
}

/// What a document transition agrees to pay in action fees, in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentActionFeeAgreementJson {
    /// The owner part the document type declares, before any multiplier, in credits.
    pub owner: Credits,
    /// The moderators part the document type declares, before any multiplier, in credits.
    pub moderators: Credits,
    /// Absent or null for a fixed fee, which no multiplier scales.
    #[serde(default)]
    pub fee_multiplier: Option<AgreedFeeMultiplierJson>,
}

impl From<DocumentActionFeeAgreement> for DocumentActionFeeAgreementJson {
    fn from(agreement: DocumentActionFeeAgreement) -> Self {
        Self {
            owner: agreement.owner(),
            moderators: agreement.moderators(),
            fee_multiplier: agreement
                .fee_multiplier()
                .map(|multiplier| AgreedFeeMultiplierJson {
                    known_permille: multiplier.known_permille,
                    increase_tolerance_percent: multiplier.increase_tolerance_percent,
                }),
        }
    }
}

impl From<DocumentActionFeeAgreementJson> for DocumentActionFeeAgreement {
    fn from(agreement: DocumentActionFeeAgreementJson) -> Self {
        DocumentActionFeeAgreementV0 {
            owner: agreement.owner,
            moderators: agreement.moderators,
            fee_multiplier: agreement
                .fee_multiplier
                .map(|multiplier| AgreedFeeMultiplier {
                    known_permille: multiplier.known_permille,
                    increase_tolerance_percent: multiplier.increase_tolerance_percent,
                }),
        }
        .into()
    }
}

impl From<DocumentActionFeeAgreementJson> for DashSDKDocumentActionFeeAgreement {
    fn from(agreement: DocumentActionFeeAgreementJson) -> Self {
        let fixed = Self {
            owner: agreement.owner,
            moderators: agreement.moderators,
            has_fee_multiplier: false,
            known_fee_multiplier_permille: 0,
            fee_multiplier_increase_tolerance_percent: 0,
        };
        match agreement.fee_multiplier {
            Some(multiplier) => Self {
                has_fee_multiplier: true,
                known_fee_multiplier_permille: multiplier.known_permille,
                fee_multiplier_increase_tolerance_percent: multiplier.increase_tolerance_percent,
                ..fixed
            },
            None => fixed,
        }
    }
}

/// Read the action fee agreement a document call was given; null agrees to nothing.
///
/// The two multiplier fields are read only when `has_fee_multiplier` is set, and the struct is
/// never read or referenced as a whole, so a C caller may leave them uninitialized for a fixed
/// fee.
///
/// # Safety
/// - `agreement` may be null; when non-null it must point to a
///   `DashSDKDocumentActionFeeAgreement` whose `owner`, `moderators` and `has_fee_multiplier` are
///   initialized, and whose other fields are when `has_fee_multiplier` is set.
pub unsafe fn convert_action_fee_agreement(
    agreement: *const DashSDKDocumentActionFeeAgreement,
) -> Option<DocumentActionFeeAgreement> {
    if agreement.is_null() {
        return None;
    }
    // SAFETY: non-null, and the caller guarantees every field read here is initialized
    let fee_multiplier = if (*agreement).has_fee_multiplier {
        Some(AgreedFeeMultiplier {
            known_permille: (*agreement).known_fee_multiplier_permille,
            increase_tolerance_percent: (*agreement).fee_multiplier_increase_tolerance_percent,
        })
    } else {
        None
    };
    Some(
        DocumentActionFeeAgreementV0 {
            owner: (*agreement).owner,
            moderators: (*agreement).moderators,
            fee_multiplier,
        }
        .into(),
    )
}

/// Quote the action fee a document type charges for an action, with the agreement to pay it
///
/// The result is JSON `null` when the type charges nothing for the action (so does every type
/// while the SDK's protocol version is below 14), else
/// `{ "charged": { "owner": n, "moderators": n }, "agreement": { "owner": n, "moderators": n, "fee_multiplier": { "known_permille": n, "increase_tolerance_percent": n } | null } }`,
/// every amount in credits:
///
/// - `charged` is what a payer pays at the known multiplier, for the host to show. An epoch with
///   another multiplier charges another amount. The contract owner does not pay the `owner` part
///   of its own contract unless the contract declares fee shares, so for the contract owner
///   `charged` may be too high; it is what any other payer pays.
/// - `agreement` names the amounts the type declares, before any multiplier. Hand it to the
///   document call as a `DashSDKDocumentActionFeeAgreement`, or to a batch item as its
///   `action_fee_agreement`. `fee_multiplier` is null for a fixed fee, which ignores the two
///   multiplier arguments.
///
/// `serialized_contract` must be the contract the user was shown, never one fetched behind their
/// back when they sign: a fee changed since is then refused instead of paid. For the same reason
/// `known_fee_multiplier_permille` is the multiplier the fee shown is priced with, in permille;
/// the current epoch's is the `fee_multiplier_permille` of `dash_sdk_system_get_current_epoch`.
/// `fee_multiplier_increase_tolerance_percent` is how far above it the multiplier of the epoch
/// the action executes in may be, in percent of it.
///
/// `action` is `"create"`, `"replace"`, `"delete"`, `"transfer"`, `"update_price"` or
/// `"purchase"`.
///
/// The contract is read from its platform serialization at the SDK's protocol version and no
/// later one, without re-validating it. Nothing is asked of the network.
///
/// Errors: `InvalidParameter` for a null or empty argument, text that is not UTF-8 or an unknown
/// action, `SerializationError` for bytes that are not a contract, `NotFound` for a document type
/// the contract does not declare.
///
/// # Safety
/// - `sdk_handle` must be a valid, non-null pointer to an initialized `SDKHandle`.
/// - `serialized_contract` must point to `serialized_contract_len` readable bytes.
/// - `document_type` and `action` must point to NUL-terminated C strings valid for the duration of
///   the call.
/// - On success the result's `data` is a heap-allocated C string the caller frees with
///   `dash_sdk_string_free`; on error the caller frees `error` with `dash_sdk_error_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_document_action_fee_quote(
    sdk_handle: *const SDKHandle,
    serialized_contract: *const u8,
    serialized_contract_len: usize,
    document_type: *const c_char,
    action: *const c_char,
    known_fee_multiplier_permille: u64,
    fee_multiplier_increase_tolerance_percent: u16,
) -> DashSDKResult {
    if sdk_handle.is_null()
        || serialized_contract.is_null()
        || document_type.is_null()
        || action.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle, serialized contract, document type or action is null".to_string(),
        ));
    }

    // SAFETY: the caller guarantees `sdk_handle` points to a live SDKWrapper
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    // SAFETY: non-null, and the caller guarantees NUL termination
    let document_type_name = match CStr::from_ptr(document_type).to_str() {
        Ok(name) => name,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };
    // SAFETY: non-null, and the caller guarantees NUL termination
    let action_name = match CStr::from_ptr(action).to_str() {
        Ok(name) => name,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };
    let fee_multiplier = AgreedFeeMultiplier {
        known_permille: known_fee_multiplier_permille,
        increase_tolerance_percent: fee_multiplier_increase_tolerance_percent,
    };

    let quote = DocumentTransitionActionType::try_from(action_name)
        .map_err(|e| DashSDKError::new(DashSDKErrorCode::InvalidParameter, e.to_string()))
        .and_then(|action| {
            let contract = deserialize_contract(
                serialized_contract,
                serialized_contract_len,
                wrapper.sdk.version(),
            )?;
            let document_type = document_type_named(&contract, document_type_name)?;
            action_fee_quote_json(document_type, action, fee_multiplier)
        });
    json_value_result(quote)
}

/// The JSON [`dash_sdk_document_action_fee_quote`] returns.
fn action_fee_quote_json(
    document_type: DocumentTypeRef<'_>,
    action: DocumentTransitionActionType,
    fee_multiplier: AgreedFeeMultiplier,
) -> Result<serde_json::Value, DashSDKError> {
    let quote = DocumentActionFeeAgreement::quote_for_document_type_action(
        document_type,
        action,
        fee_multiplier,
    )
    .map_err(|e| {
        DashSDKError::new(
            DashSDKErrorCode::ProtocolError,
            format!("Failed to price the action fee: {}", e),
        )
    })?;
    let Some(DocumentActionFeeQuote { charged, agreement }) = quote else {
        return Ok(serde_json::Value::Null);
    };
    Ok(json!({
        "charged": { "owner": charged.owner, "moderators": charged.moderators },
        "agreement": DocumentActionFeeAgreementJson::from(agreement),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::{
        create_mock_sdk_handle_at, create_mock_sdk_handle_at_latest_version,
        destroy_mock_sdk_handle, take_json_result,
    };
    use dash_sdk::dpp::data_contract::DataContractFactory;
    use dash_sdk::dpp::platform_value::platform_value;
    use dash_sdk::dpp::prelude::Identifier;
    use dash_sdk::dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dash_sdk::dpp::version::PlatformVersion;
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::ptr;

    const BY_MULTIPLIER: DashSDKDocumentActionFeeAgreement = DashSDKDocumentActionFeeAgreement {
        owner: 10,
        moderators: 20,
        has_fee_multiplier: true,
        known_fee_multiplier_permille: 1500,
        fee_multiplier_increase_tolerance_percent: 25,
    };

    /// The agreement a document call reads from `agreement`.
    fn read(agreement: *const DashSDKDocumentActionFeeAgreement) -> DocumentActionFeeAgreement {
        unsafe { convert_action_fee_agreement(agreement) }.expect("an agreement")
    }

    /// A `post` type charging by the fee multiplier and a `note` type charging a fixed fee.
    fn serialized_contract() -> Vec<u8> {
        let platform_version = PlatformVersion::latest();
        let properties = platform_value!({
            "text": { "type": "string", "maxLength": 64, "position": 0 }
        });
        let documents = platform_value!({
            "post": {
                "type": "object",
                "actionFees": {
                    "create": { "owner": 1001, "moderators": 2000 },
                    "update_price": { "owner": 7 }
                },
                "properties": properties.clone(),
                "additionalProperties": false
            },
            "note": {
                "type": "object",
                "actionFees": { "pricing": "fixed", "delete": { "owner": 1001 } },
                "properties": properties,
                "additionalProperties": false
            }
        });
        DataContractFactory::new(platform_version.protocol_version)
            .expect("factory for the protocol version")
            .create_with_value_config(Identifier::new([1; 32]), 1, documents, None, None)
            .expect("contract charging action fees")
            .data_contract()
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("serialized contract")
    }

    /// The quote at a multiplier of 1.5 times with a tolerance of 20 percent.
    fn quote(
        sdk: *const SDKHandle,
        contract: &[u8],
        document_type: &str,
        action: &str,
    ) -> Result<serde_json::Value, (DashSDKErrorCode, String)> {
        let document_type = CString::new(document_type).expect("no NUL in the type name");
        let action = CString::new(action).expect("no NUL in the action");
        take_json_result(unsafe {
            dash_sdk_document_action_fee_quote(
                sdk,
                contract.as_ptr(),
                contract.len(),
                document_type.as_ptr(),
                action.as_ptr(),
                1500,
                20,
            )
        })
    }

    #[test]
    fn should_name_the_fee_multiplier_only_when_the_struct_has_one() {
        let agreed = read(&BY_MULTIPLIER);
        assert_eq!((agreed.owner(), agreed.moderators()), (10, 20));
        assert_eq!(
            agreed.fee_multiplier(),
            Some(AgreedFeeMultiplier {
                known_permille: 1500,
                increase_tolerance_percent: 25
            })
        );

        // A C caller sets three fields for a fixed fee; the multiplier's stay uninitialized.
        let mut fixed = MaybeUninit::<DashSDKDocumentActionFeeAgreement>::uninit();
        let agreement = fixed.as_mut_ptr();
        // SAFETY: each write is to a field of a local, through its raw pointer
        unsafe {
            ptr::addr_of_mut!((*agreement).owner).write(10);
            ptr::addr_of_mut!((*agreement).moderators).write(20);
            ptr::addr_of_mut!((*agreement).has_fee_multiplier).write(false);
        }
        let fixed = read(agreement);
        assert_eq!((fixed.owner(), fixed.moderators()), (10, 20));
        assert_eq!(fixed.fee_multiplier(), None);
    }

    #[test]
    fn should_read_no_agreement_from_a_null_pointer() {
        assert_eq!(unsafe { convert_action_fee_agreement(ptr::null()) }, None);
    }

    #[test]
    fn should_give_the_same_agreement_through_json_and_through_the_struct() {
        for (json, multiplier) in [
            (
                json!({ "owner": 10, "moderators": 20,
                    "fee_multiplier": { "known_permille": 1500, "increase_tolerance_percent": 25 } }),
                true,
            ),
            (
                json!({ "owner": 10, "moderators": 20, "fee_multiplier": null }),
                false,
            ),
        ] {
            let from_json: DocumentActionFeeAgreementJson =
                serde_json::from_value(json.clone()).expect("an agreement");
            let agreement = DocumentActionFeeAgreement::from(from_json);
            assert_eq!(agreement.fee_multiplier().is_some(), multiplier);
            assert_eq!(
                read(&DashSDKDocumentActionFeeAgreement::from(from_json)),
                agreement
            );
            assert_eq!(
                serde_json::to_value(DocumentActionFeeAgreementJson::from(agreement))
                    .expect("serializes"),
                json
            );
        }
    }

    #[test]
    fn should_read_an_absent_fee_multiplier_as_a_fixed_fee_and_refuse_a_half_stated_agreement() {
        let read = serde_json::from_value::<DocumentActionFeeAgreementJson>;
        let fixed = read(json!({ "owner": 1, "moderators": 0 })).expect("a fixed fee");
        assert_eq!(fixed.fee_multiplier, None);

        for refused in [
            json!({ "owner": 1 }),
            json!({ "moderators": 1 }),
            json!({ "owner": 1, "moderators": -1 }),
            json!({ "owner": 1, "moderators": 0, "feeMultiplier": null }),
            json!({ "owner": 1, "moderators": 0, "fee_multiplier": { "known_permille": 1000 } }),
            json!({ "owner": 1, "moderators": 0, "fee_multiplier":
                { "known_permille": 1000, "increase_tolerance_percent": 0, "extra": 1 } }),
        ] {
            assert!(read(refused.clone()).is_err(), "{refused}");
        }
    }

    #[test]
    fn should_quote_what_is_charged_at_the_multiplier_beside_the_declared_amounts() {
        let sdk = create_mock_sdk_handle_at_latest_version();
        let contract = serialized_contract();
        let create = quote(sdk, &contract, "post", "create");
        let update_price = quote(sdk, &contract, "post", "update_price");
        destroy_mock_sdk_handle(sdk);

        let multiplier = json!({ "known_permille": 1500, "increase_tolerance_percent": 20 });
        // Rounded down to the credit, as consensus charges it.
        assert_eq!(
            create.expect("a quote"),
            json!({
                "charged": { "owner": 1501, "moderators": 3000 },
                "agreement": { "owner": 1001, "moderators": 2000, "fee_multiplier": multiplier },
            })
        );
        assert_eq!(
            update_price.expect("a quote"),
            json!({
                "charged": { "owner": 10, "moderators": 0 },
                "agreement": { "owner": 7, "moderators": 0, "fee_multiplier": multiplier },
            })
        );
    }

    #[test]
    fn should_quote_a_fixed_fee_without_the_multiplier() {
        let sdk = create_mock_sdk_handle_at_latest_version();
        let fixed = quote(sdk, &serialized_contract(), "note", "delete");
        destroy_mock_sdk_handle(sdk);

        assert_eq!(
            fixed.expect("a quote"),
            json!({
                "charged": { "owner": 1001, "moderators": 0 },
                "agreement": { "owner": 1001, "moderators": 0, "fee_multiplier": null },
            })
        );
    }

    #[test]
    fn should_quote_null_for_an_action_that_charges_nothing() {
        let contract = serialized_contract();
        let sdk = create_mock_sdk_handle_at_latest_version();
        for (document_type, action) in [
            ("post", "replace"),
            ("post", "delete"),
            ("post", "transfer"),
            ("post", "purchase"),
            ("note", "create"),
        ] {
            assert_eq!(
                quote(sdk, &contract, document_type, action),
                Ok(serde_json::Value::Null),
                "{document_type} {action}"
            );
        }
        destroy_mock_sdk_handle(sdk);

        // No document type charges a fee before protocol version 14, whatever its schema says.
        let before =
            create_mock_sdk_handle_at(PlatformVersion::get(13).expect("protocol version 13"));
        let free = quote(before, &contract, "post", "create");
        destroy_mock_sdk_handle(before);
        assert_eq!(free, Ok(serde_json::Value::Null));
    }

    #[test]
    fn should_refuse_to_quote_what_it_cannot_read() {
        let sdk = create_mock_sdk_handle_at_latest_version();
        let contract = serialized_contract();
        let unknown_action = quote(sdk, &contract, "post", "rename");
        let unknown_type = quote(sdk, &contract, "letter", "create");
        let not_a_contract = quote(sdk, &[0xff, 0x00, 0x13], "post", "create");
        let empty = quote(sdk, &[], "post", "create");
        destroy_mock_sdk_handle(sdk);

        let (code, message) = unknown_action.expect_err("refused");
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
        assert!(message.contains("rename"), "{message}");
        let (code, message) = unknown_type.expect_err("refused");
        assert_eq!(code, DashSDKErrorCode::NotFound);
        assert!(message.contains("'letter' not found"), "{message}");
        assert_eq!(
            not_a_contract.expect_err("refused").0,
            DashSDKErrorCode::SerializationError
        );
        assert_eq!(
            empty.expect_err("refused").0,
            DashSDKErrorCode::InvalidParameter
        );
    }

    #[test]
    fn should_refuse_to_quote_null_arguments_and_text_that_is_not_utf8() {
        let sdk = create_mock_sdk_handle_at_latest_version();
        let contract = serialized_contract();
        let post = CString::new("post").expect("no NUL");
        let create = CString::new("create").expect("no NUL");
        let not_utf8 = CString::new([0xff, 0xfe]).expect("no NUL");
        let call = |sdk, contract: *const u8, length, document_type, action| {
            take_json_result(unsafe {
                dash_sdk_document_action_fee_quote(
                    sdk,
                    contract,
                    length,
                    document_type,
                    action,
                    1000,
                    0,
                )
            })
        };
        let (bytes, length) = (contract.as_ptr(), contract.len());
        let (post, create) = (post.as_ptr(), create.as_ptr());
        let sdk_ptr: *const SDKHandle = sdk;
        let outcomes = [
            call(ptr::null(), bytes, length, post, create),
            call(sdk_ptr, ptr::null(), length, post, create),
            call(sdk_ptr, bytes, length, ptr::null(), create),
            call(sdk_ptr, bytes, length, post, ptr::null()),
            call(sdk_ptr, bytes, length, not_utf8.as_ptr(), create),
            call(sdk_ptr, bytes, length, post, not_utf8.as_ptr()),
        ];
        destroy_mock_sdk_handle(sdk);

        for outcome in outcomes {
            assert_eq!(
                outcome.expect_err("refused").0,
                DashSDKErrorCode::InvalidParameter
            );
        }
    }
}
