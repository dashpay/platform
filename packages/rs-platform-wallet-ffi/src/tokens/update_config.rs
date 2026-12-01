//! FFI binding for `IdentityWallet::token_update_config_and_refresh_with_external_signer`.

use std::ffi::CStr;
use std::os::raw::c_char;

use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::GroupContractPosition;
use dpp::prelude::Identifier;
use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};
use platform_wallet::TokenConfigUpdateOutcome;
use rs_sdk_ffi::{SignerHandle, VTableSigner};
use serde_json::{json, Value};

use super::group_info::decode_group_info;
use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// `change_item_tag` for `TokenConfigurationChangeItem::MaxSupply`.
const TAG_MAX_SUPPLY: u8 = 0;
/// `change_item_tag` for `TokenConfigurationChangeItem::MarketplaceTradeMode`.
const TAG_MARKETPLACE_TRADE_MODE: u8 = 1;
/// `change_item_tag` for `TokenConfigurationChangeItem::NewTokensDestinationIdentity`.
const TAG_NEW_TOKENS_DESTINATION_IDENTITY: u8 = 2;
/// `change_item_tag` for `TokenConfigurationChangeItem::MintingAllowChoosingDestination`.
const TAG_MINTING_ALLOW_CHOOSING_DESTINATION: u8 = 3;
/// `change_item_tag` for `TokenConfigurationChangeItem::MainControlGroup`.
const TAG_MAIN_CONTROL_GROUP: u8 = 4;
/// `change_item_tag` for `TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing`.
const TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING: u8 = 5;

unsafe fn decode_change_item(
    tag: u8,
    payload_json: *const c_char,
) -> Result<TokenConfigurationChangeItem, PlatformWalletFFIResult> {
    match tag {
        TAG_MAX_SUPPLY => decode_max_supply_payload(payload_json),
        TAG_MARKETPLACE_TRADE_MODE => decode_marketplace_trade_mode_payload(payload_json),
        TAG_NEW_TOKENS_DESTINATION_IDENTITY => {
            let (item, field) = ("NewTokensDestinationIdentity", "identityId");
            let identity: Option<Identifier> =
                serde_json::from_value(payload_field(payload_json, item, field)?)
                    .map_err(|e| invalid_payload_field(item, field, e))?;
            Ok(TokenConfigurationChangeItem::NewTokensDestinationIdentity(
                identity,
            ))
        }
        TAG_MINTING_ALLOW_CHOOSING_DESTINATION => {
            let (item, field) = ("MintingAllowChoosingDestination", "allow");
            let allow: bool = serde_json::from_value(payload_field(payload_json, item, field)?)
                .map_err(|e| invalid_payload_field(item, field, e))?;
            Ok(TokenConfigurationChangeItem::MintingAllowChoosingDestination(allow))
        }
        TAG_MAIN_CONTROL_GROUP => {
            let (item, field) = ("MainControlGroup", "groupPosition");
            let position: Option<GroupContractPosition> =
                serde_json::from_value(payload_field(payload_json, item, field)?)
                    .map_err(|e| invalid_payload_field(item, field, e))?;
            Ok(TokenConfigurationChangeItem::MainControlGroup(position))
        }
        TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING => {
            let minimum = decode_minimum_pool_notes_payload(payload_json)?;
            Ok(TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing(
                minimum,
            ))
        }
        other => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("change_item_tag {other} not yet supported by FFI (tags 0 to 5 are wired in this release)"),
        )),
    }
}

/// The value of `field` in the payload object of change item `item`. The
/// caller decodes it with the JSON form dpp gives the value; whether Platform
/// accepts the value (the identity or group exists, the signer may make the
/// change) is Platform's decision, not made here.
///
/// A null `payload_json` is `ErrorNullPointer`, text that is not JSON is
/// `ErrorDeserialization`, and a payload without `field` is
/// `ErrorInvalidParameter`. A `field` that is present and JSON `null` is
/// returned as `Value::Null`, for the items whose value may be removed.
unsafe fn payload_field(
    payload_json: *const c_char,
    item: &str,
    field: &str,
) -> Result<Value, PlatformWalletFFIResult> {
    if payload_json.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            format!("change_item_payload_json is null (expected JSON object for {item})"),
        ));
    }
    let payload_str = CStr::from_ptr(payload_json).to_str()?;
    let mut parsed: Value = serde_json::from_str(payload_str)?;
    match parsed.get_mut(field) {
        Some(value) => Ok(value.take()),
        None => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("{item} payload missing required field '{field}'"),
        )),
    }
}

/// The `ErrorInvalidParameter` for a `field` of change item `item`'s payload
/// that dpp's JSON form of the value does not accept.
fn invalid_payload_field(
    item: &str,
    field: &str,
    error: serde_json::Error,
) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorInvalidParameter,
        format!("'{field}' of the {item} payload is not valid: {error}"),
    )
}

/// Decode `{"minimumPoolNotes":"<u64>"}`. The count is a decimal string, like
/// `newMaxSupply`, so a host whose JSON numbers are doubles sends it exactly.
unsafe fn decode_minimum_pool_notes_payload(
    payload_json: *const c_char,
) -> Result<u64, PlatformWalletFFIResult> {
    let value = payload_field(
        payload_json,
        "MinimumPoolNotesForOutgoing",
        "minimumPoolNotes",
    )?;
    let Value::String(text) = value else {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "'minimumPoolNotes' must be a string-encoded u64",
        ));
    };
    text.parse::<u64>().map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("'minimumPoolNotes' is not a valid u64: {e}"),
        )
    })
}

/// Decode `{"tradeMode":{"Tradeable":{"minFill":<u64>}}}` or
/// `{"tradeMode":"NotTradeable"}`, the forms dpp gives the modes in a contract's
/// JSON (`minFill` a number, or a decimal string above 2^53 - 1). Whether the
/// token may take the mode is Platform's decision, not made here.
unsafe fn decode_marketplace_trade_mode_payload(
    payload_json: *const c_char,
) -> Result<TokenConfigurationChangeItem, PlatformWalletFFIResult> {
    if payload_json.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "change_item_payload_json is null (expected JSON object for MarketplaceTradeMode)",
        ));
    }
    let payload_str = CStr::from_ptr(payload_json).to_str()?;
    let parsed: Value = serde_json::from_str(payload_str)?;

    let Some(trade_mode_field) = parsed.get("tradeMode") else {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "MarketplaceTradeMode payload missing required field 'tradeMode'",
        ));
    };
    let trade_mode: TokenTradeMode =
        serde_json::from_value(trade_mode_field.clone()).map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("'tradeMode' is not a token trade mode: {e}"),
            )
        })?;

    Ok(TokenConfigurationChangeItem::MarketplaceTradeMode(
        trade_mode,
    ))
}

unsafe fn decode_max_supply_payload(
    payload_json: *const c_char,
) -> Result<TokenConfigurationChangeItem, PlatformWalletFFIResult> {
    if payload_json.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "change_item_payload_json is null (expected JSON object for MaxSupply)",
        ));
    }
    let payload_str = CStr::from_ptr(payload_json).to_str()?;
    let parsed: Value = serde_json::from_str(payload_str)?;

    let new_max_supply_field = match parsed.get("newMaxSupply") {
        Some(v) => v,
        None => {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "MaxSupply payload missing required field 'newMaxSupply'",
            ));
        }
    };

    let new_max_supply: Option<u64> = match new_max_supply_field {
        Value::Null => None,
        Value::String(s) => Some(s.parse::<u64>().map_err(|e| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                format!("'newMaxSupply' is not a valid u64: {e}"),
            )
        })?),
        _ => {
            return Err(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                "'newMaxSupply' must be a string-encoded u64 or null",
            ));
        }
    };

    Ok(TokenConfigurationChangeItem::MaxSupply(new_max_supply))
}

/// The JSON `platform_wallet_token_update_config_and_refresh` writes for
/// `outcome`, at the SDK's protocol version `platform_version`:
///
/// - `{"outcome":"pending"}`: a group action still waiting for signatures.
/// - `{"outcome":"applied","contract":{…},"serializationHex":"…"}`: the
///   contract the update produced, as the contract fetch returns it (JSON in
///   its serialization format, and its platform serialization).
/// - `{"outcome":"appliedNotRefreshed","minimumVersion":N,"reason":"…"}`.
fn outcome_json(
    outcome: TokenConfigUpdateOutcome,
    platform_version: &PlatformVersion,
) -> Result<Value, PlatformWalletFFIResult> {
    Ok(match outcome {
        TokenConfigUpdateOutcome::Pending => json!({ "outcome": "pending" }),
        TokenConfigUpdateOutcome::Applied {
            contract,
            serialization,
        } => {
            let format: DataContractInSerializationFormat = contract
                .try_into_platform_versioned(platform_version)
                .map_err(|e| {
                    PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorSerialization,
                        format!("Failed to convert the contract to its serialization format: {e}"),
                    )
                })?;
            json!({
                "outcome": "applied",
                "contract": serde_json::to_value(&format)?,
                "serializationHex": hex::encode(serialization),
            })
        }
        TokenConfigUpdateOutcome::AppliedNotRefreshed {
            minimum_version,
            reason,
        } => json!({
            "outcome": "appliedNotRefreshed",
            "minimumVersion": minimum_version,
            "reason": reason,
        }),
    })
}

/// Update the configuration of the token at `token_position` on
/// `token_contract_id`, then report what the update did.
///
/// `change_item_tag` names the one configuration item to change and
/// `change_item_payload_json` carries its new value:
///
/// - `0`, max supply: `{"newMaxSupply":"<u64>"}`, or `{"newMaxSupply":null}`
///   to remove the cap.
/// - `1`, marketplace trade mode: `{"tradeMode":{"Tradeable":{"minFill":<u64>}}}`
///   or `{"tradeMode":"NotTradeable"}`.
/// - `2`, new tokens destination identity: `{"identityId":"<base58>"}`, or
///   `{"identityId":null}` to remove it.
/// - `3`, minting allow choosing destination: `{"allow":true}` or
///   `{"allow":false}`.
/// - `4`, main control group: `{"groupPosition":<u16>}`, or
///   `{"groupPosition":null}` to remove it.
/// - `5`, minimum pool notes for outgoing: `{"minimumPoolNotes":"<u64>"}`.
///
/// # Safety
/// - `out_json` must be a writable `*mut *mut c_char`. On success it receives
///   the outcome JSON described at [`outcome_json`]; free it with
///   `platform_wallet_string_free`. On error it is left null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_update_config_and_refresh(
    wallet_handle: Handle,
    identity_id: *const u8,
    token_contract_id: *const u8,
    token_position: u16,
    change_item_tag: u8,
    change_item_payload_json: *const c_char,
    public_note: *const c_char,
    group_info_kind: u8,
    group_info_position: u16,
    group_info_action_id: *const u8,
    group_info_action_is_proposer: bool,
    signer_handle: *mut SignerHandle,
    out_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(signer_handle);
    check_ptr!(out_json);
    *out_json = std::ptr::null_mut();

    let id = unwrap_result_or_return!(read_identifier(identity_id));
    let contract_id = unwrap_result_or_return!(read_identifier(token_contract_id));
    let change_item = unwrap_result_or_return!(decode_change_item(
        change_item_tag,
        change_item_payload_json
    ));
    let public_note_str = if public_note.is_null() {
        None
    } else {
        let s = unwrap_result_or_return!(CStr::from_ptr(public_note).to_str());
        (!s.is_empty()).then(|| s.to_owned())
    };
    let group_info = unwrap_result_or_return!(decode_group_info(
        group_info_kind,
        group_info_position,
        group_info_action_id,
        group_info_action_is_proposer,
    ));

    let signer_addr = signer_handle as usize;
    // Clone the identity wallet under the registry guard and run the update
    // and its contract refetch outside it, so the broadcast, the proofs and
    // the retry waits do not hold the registry lock.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        (wallet.identity().clone(), wallet.sdk().version())
    });
    let (identity_wallet, platform_version) = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        identity_wallet
            .token_update_config_and_refresh_with_external_signer(
                id,
                contract_id,
                token_position,
                change_item,
                public_note_str,
                group_info,
                signer,
            )
            .await
    });
    let outcome = unwrap_result_or_return!(result);
    let value = unwrap_result_or_return!(outcome_json(outcome, platform_version));
    let serialized = unwrap_result_or_return!(serde_json::to_string(&value));
    let cstring = unwrap_result_or_return!(std::ffi::CString::new(serialized));
    *out_json = cstring.into_raw();
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::fixtures::get_data_contract_fixture;

    #[test]
    fn should_write_pending_and_not_refreshed_outcomes() {
        let version = PlatformVersion::latest();
        assert_eq!(
            outcome_json(TokenConfigUpdateOutcome::Pending, version).unwrap(),
            json!({ "outcome": "pending" })
        );
        assert_eq!(
            outcome_json(
                TokenConfigUpdateOutcome::AppliedNotRefreshed {
                    minimum_version: 3,
                    reason: "behind".to_string(),
                },
                version
            )
            .unwrap(),
            json!({ "outcome": "appliedNotRefreshed", "minimumVersion": 3, "reason": "behind" })
        );
    }

    #[test]
    fn should_write_the_applied_contract_with_its_serialization() {
        let version = PlatformVersion::latest();
        let contract =
            get_data_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
        let value = outcome_json(
            TokenConfigUpdateOutcome::Applied {
                contract,
                serialization: vec![0xab, 0x01],
            },
            version,
        )
        .unwrap();
        assert_eq!(value["outcome"], "applied");
        assert_eq!(value["serializationHex"], "ab01");
        assert!(value["contract"]["id"].is_string(), "{value}");
    }

    fn cstr(s: &str) -> std::ffi::CString {
        std::ffi::CString::new(s).unwrap()
    }

    #[test]
    fn decode_max_supply_some() {
        unsafe {
            let payload = cstr(r#"{"newMaxSupply":"1000000"}"#);
            let item = decode_change_item(TAG_MAX_SUPPLY, payload.as_ptr()).unwrap();
            match item {
                TokenConfigurationChangeItem::MaxSupply(Some(v)) => assert_eq!(v, 1_000_000),
                other => panic!("expected MaxSupply(Some), got {other:?}"),
            }
        }
    }

    #[test]
    fn decode_max_supply_none_removes_cap() {
        unsafe {
            let payload = cstr(r#"{"newMaxSupply":null}"#);
            let item = decode_change_item(TAG_MAX_SUPPLY, payload.as_ptr()).unwrap();
            match item {
                TokenConfigurationChangeItem::MaxSupply(None) => {}
                other => panic!("expected MaxSupply(None), got {other:?}"),
            }
        }
    }

    #[test]
    fn decode_max_supply_missing_field() {
        unsafe {
            let payload = cstr(r#"{}"#);
            let result = decode_change_item(TAG_MAX_SUPPLY, payload.as_ptr());
            match result {
                Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                _ => panic!("expected ErrorInvalidParameter"),
            }
        }
    }

    #[test]
    fn should_decode_both_marketplace_trade_modes() {
        unsafe {
            for (json, mode) in [
                (
                    r#"{"Tradeable":{"minFill":1000}}"#,
                    TokenTradeMode::Tradeable { min_fill: 1000 },
                ),
                (
                    r#"{"Tradeable":{"minFill":"9223372036854775807"}}"#,
                    TokenTradeMode::Tradeable {
                        min_fill: i64::MAX as u64,
                    },
                ),
                (r#""NotTradeable""#, TokenTradeMode::NotTradeable),
            ] {
                let payload = cstr(&format!(r#"{{"tradeMode":{json}}}"#));
                let item =
                    decode_change_item(TAG_MARKETPLACE_TRADE_MODE, payload.as_ptr()).unwrap();
                assert_eq!(
                    item,
                    TokenConfigurationChangeItem::MarketplaceTradeMode(mode)
                );
            }
        }
    }

    #[test]
    fn should_refuse_a_marketplace_trade_mode_payload_without_a_known_mode() {
        unsafe {
            for payload in [
                r#"{}"#,
                r#"{"tradeMode":"Sometimes"}"#,
                r#"{"tradeMode":1}"#,
                // A tradeable mode names its minimum fill.
                r#"{"tradeMode":"Tradeable"}"#,
            ] {
                let payload = cstr(payload);
                let result = decode_change_item(TAG_MARKETPLACE_TRADE_MODE, payload.as_ptr());
                match result {
                    Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                    other => panic!("expected ErrorInvalidParameter, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn should_refuse_a_null_marketplace_trade_mode_payload() {
        unsafe {
            let result = decode_change_item(TAG_MARKETPLACE_TRADE_MODE, std::ptr::null());
            match result {
                Err(r) if r.code == PlatformWalletFFIResultCode::ErrorNullPointer => {}
                other => panic!("expected ErrorNullPointer, got {other:?}"),
            }
        }
    }

    #[test]
    fn should_decode_a_new_tokens_destination_identity_and_its_removal() {
        unsafe {
            let id = Identifier::from([7u8; 32]);
            let payload = cstr(&json!({ "identityId": id }).to_string());
            assert_eq!(
                decode_change_item(TAG_NEW_TOKENS_DESTINATION_IDENTITY, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::NewTokensDestinationIdentity(Some(id))
            );

            let payload = cstr(r#"{"identityId":null}"#);
            assert_eq!(
                decode_change_item(TAG_NEW_TOKENS_DESTINATION_IDENTITY, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::NewTokensDestinationIdentity(None)
            );
        }
    }

    #[test]
    fn should_decode_minting_allow_choosing_destination() {
        unsafe {
            for allow in [true, false] {
                let payload = cstr(&format!(r#"{{"allow":{allow}}}"#));
                assert_eq!(
                    decode_change_item(TAG_MINTING_ALLOW_CHOOSING_DESTINATION, payload.as_ptr())
                        .unwrap(),
                    TokenConfigurationChangeItem::MintingAllowChoosingDestination(allow)
                );
            }
        }
    }

    #[test]
    fn should_decode_a_main_control_group_and_its_removal() {
        unsafe {
            let payload = cstr(r#"{"groupPosition":65535}"#);
            assert_eq!(
                decode_change_item(TAG_MAIN_CONTROL_GROUP, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::MainControlGroup(Some(u16::MAX))
            );

            let payload = cstr(r#"{"groupPosition":null}"#);
            assert_eq!(
                decode_change_item(TAG_MAIN_CONTROL_GROUP, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::MainControlGroup(None)
            );
        }
    }

    #[test]
    fn should_decode_minimum_pool_notes_for_outgoing_over_the_full_u64_range() {
        unsafe {
            let payload = cstr(r#"{"minimumPoolNotes":"18446744073709551615"}"#);
            assert_eq!(
                decode_change_item(TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing(u64::MAX)
            );
        }
    }

    #[test]
    fn should_refuse_a_simple_value_payload_it_cannot_read() {
        unsafe {
            for (tag, payload) in [
                (TAG_NEW_TOKENS_DESTINATION_IDENTITY, r#"{}"#),
                (
                    TAG_NEW_TOKENS_DESTINATION_IDENTITY,
                    r#"{"identityId":"not an identifier"}"#,
                ),
                (TAG_NEW_TOKENS_DESTINATION_IDENTITY, r#"{"identityId":7}"#),
                (TAG_MINTING_ALLOW_CHOOSING_DESTINATION, r#"{}"#),
                (TAG_MINTING_ALLOW_CHOOSING_DESTINATION, r#"{"allow":"yes"}"#),
                (TAG_MINTING_ALLOW_CHOOSING_DESTINATION, r#"{"allow":null}"#),
                (TAG_MAIN_CONTROL_GROUP, r#"{}"#),
                (TAG_MAIN_CONTROL_GROUP, r#"{"groupPosition":65536}"#),
                (TAG_MAIN_CONTROL_GROUP, r#"{"groupPosition":-1}"#),
                (TAG_MAIN_CONTROL_GROUP, r#"{"groupPosition":"2"}"#),
                (TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING, r#"{}"#),
                (
                    TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING,
                    r#"{"minimumPoolNotes":10}"#,
                ),
                (
                    TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING,
                    r#"{"minimumPoolNotes":null}"#,
                ),
                (
                    TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING,
                    r#"{"minimumPoolNotes":"-1"}"#,
                ),
            ] {
                let c_payload = cstr(payload);
                match decode_change_item(tag, c_payload.as_ptr()) {
                    Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                    other => {
                        panic!("tag {tag} {payload}: expected ErrorInvalidParameter, got {other:?}")
                    }
                }
            }
        }
    }

    #[test]
    fn should_refuse_a_null_or_malformed_simple_value_payload() {
        unsafe {
            for tag in [
                TAG_NEW_TOKENS_DESTINATION_IDENTITY,
                TAG_MINTING_ALLOW_CHOOSING_DESTINATION,
                TAG_MAIN_CONTROL_GROUP,
                TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING,
            ] {
                match decode_change_item(tag, std::ptr::null()) {
                    Err(r) if r.code == PlatformWalletFFIResultCode::ErrorNullPointer => {}
                    other => panic!("tag {tag}: expected ErrorNullPointer, got {other:?}"),
                }
                let payload = cstr("not json");
                match decode_change_item(tag, payload.as_ptr()) {
                    Err(r) if r.code == PlatformWalletFFIResultCode::ErrorDeserialization => {}
                    other => panic!("tag {tag}: expected ErrorDeserialization, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn decode_unsupported_tag_rejected() {
        unsafe {
            let payload = cstr(r#"{}"#);
            let result = decode_change_item(255, payload.as_ptr());
            match result {
                Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                _ => panic!("expected ErrorInvalidParameter for unsupported tag"),
            }
        }
    }

    #[test]
    fn decode_invalid_json() {
        unsafe {
            let payload = cstr("not json");
            let result = decode_change_item(TAG_MAX_SUPPLY, payload.as_ptr());
            match result {
                Err(r) if r.code == PlatformWalletFFIResultCode::ErrorDeserialization => {}
                _ => panic!("expected ErrorDeserialization"),
            }
        }
    }
}
