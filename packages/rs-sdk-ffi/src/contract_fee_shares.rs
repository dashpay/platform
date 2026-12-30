//! The fee shares of a data contract (protocol version 16): the reads. Thin bindings over
//! `dash_sdk::platform::contract_fee_shares`: rs-sdk decides everything (the page caps, the
//! cursor of the next page, which offer is a seller's own); these functions read C arguments,
//! call one rs-sdk entry point, and write the result as JSON.
//!
//! # Reading
//!
//! Every read returns a JSON object (freed with `dash_sdk_string_free`), or no data when rs-sdk
//! returns none. The shapes follow the wasm bindings (`getContractFeeShareHolding`,
//! `getContractFeeShareHolders`, `getContractFeeShareOffers`, `getContractFeeShareOffer`):
//! camelCase names, identifiers as base58 strings, a number of shares and an amount of credits
//! as JSON integers. The two values 128 bits wide (`settledIndex`, `paidOut`) are decimal
//! strings. A paged read carries the cursor of its next page, which the caller passes back as
//! it is; a page without one is the last.
//!
//! What a holding is owed is not in these answers: it needs the contract's number of shares,
//! and rs-sdk computes it from a holding state and a contract the caller holds
//! (`ContractFeeShareHoldingState::owed`). The platform wallet's fee claim eligibility read
//! gives it for the identities of a wallet.
//!
//! Below protocol version 16 none of these requests is sent: the SDK's protocol gate refuses
//! it first, as it does the contract moderation reads below 14 (see
//! [`contract_moderation`](crate::contract_moderation) for how to tell why).

use crate::contract_moderation::page_limit;
use crate::decision_proposal::{
    json_result, optional_identifier, required_identifier, sdk_wrapper,
};
use crate::types::SDKHandle;
use crate::{DashSDKResult, FFIError};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::contract_fee_shares::{
    ContractFeeShareHolders, ContractFeeShareHoldersPageQuery, ContractFeeShareHolding,
    ContractFeeShareHoldingQuery, ContractFeeShareHoldingState, ContractFeeShareOffer,
    ContractFeeShareOffers, ContractFeeShareOffersPageQuery,
};
use dash_sdk::platform::{Fetch, FetchMany};
use serde_json::{json, Map, Value as JsonValue};
use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn base58(id: Identifier) -> String {
    id.to_string(Encoding::Base58)
}

/// A holding as its JSON object: `{"shares", "settledIndex", "unclaimed"}`. `settledIndex` is
/// 128 bits wide and a decimal string. Public for the platform wallet FFI, which writes the
/// holdings a fee share write and a fee claim prove with this same writer, so a host decodes
/// a holding with one type wherever it comes from.
pub fn contract_fee_share_holding_json(holding: &ContractFeeShareHolding) -> JsonValue {
    json!({
        "shares": holding.shares,
        "settledIndex": holding.settled_index.to_string(),
        "unclaimed": holding.unclaimed,
    })
}

/// An offer as its JSON object: `{"shares", "pricePerShare"}`. Public for the platform wallet
/// FFI, as [`contract_fee_share_holding_json`] is.
pub fn contract_fee_share_offer_json(offer: &ContractFeeShareOffer) -> JsonValue {
    json!({
        "shares": offer.shares,
        "pricePerShare": offer.price_per_share,
    })
}

/// `object` with `key` set to `value`: a row that carries its id beside the fields of
/// [`contract_fee_share_holding_json`] or [`contract_fee_share_offer_json`].
fn with_id(object: JsonValue, key: &str, id: Identifier) -> JsonValue {
    match object {
        JsonValue::Object(mut fields) => {
            fields.insert(key.to_string(), json!(base58(id)));
            JsonValue::Object(fields)
        }
        other => other,
    }
}

/// One identity's holding with the pot and what was paid out; `holding` only when the identity
/// holds one, `paidOut` (a decimal string) only when the contract declares fee shares.
fn holding_state_json(state: &ContractFeeShareHoldingState) -> JsonValue {
    let mut object = Map::new();
    object.insert("contractId".to_string(), json!(base58(state.contract_id)));
    if let Some(holding) = &state.holding {
        object.insert(
            "holding".to_string(),
            contract_fee_share_holding_json(holding),
        );
    }
    object.insert("potCredits".to_string(), json!(state.pot_credits));
    if let Some(paid_out) = state.paid_out {
        object.insert("paidOut".to_string(), json!(paid_out.to_string()));
    }
    JsonValue::Object(object)
}

/// One page of holders in the order it came in, with `nextStartAfter` when `query.after(page)`
/// gives a next page.
fn holders_json(
    page: &ContractFeeShareHolders,
    query: &ContractFeeShareHoldersPageQuery,
) -> JsonValue {
    let holders = page
        .iter()
        .filter_map(|(identity_id, holding)| {
            let holding = contract_fee_share_holding_json(holding.as_ref()?);
            Some(with_id(holding, "identityId", *identity_id))
        })
        .collect();
    let mut object = Map::new();
    object.insert("holders".to_string(), JsonValue::Array(holders));
    if let Some(start_after) = query.after(page).and_then(|next| next.query.start_after) {
        object.insert("nextStartAfter".to_string(), json!(base58(start_after)));
    }
    JsonValue::Object(object)
}

/// One seller's open offer: the offer's fields with the seller's id beside them.
fn open_offer_json(seller_id: Identifier, offer: &ContractFeeShareOffer) -> JsonValue {
    with_id(contract_fee_share_offer_json(offer), "sellerId", seller_id)
}

/// One page of offers in the order it came in, the sellers', with `nextStartAfter` when
/// `query.after(page)` gives a next page. Nothing is sorted here.
fn offers_json(
    page: &ContractFeeShareOffers,
    query: &ContractFeeShareOffersPageQuery,
) -> JsonValue {
    let offers = page
        .iter()
        .filter_map(|(seller_id, offer)| Some(open_offer_json(*seller_id, offer.as_ref()?)))
        .collect();
    let mut object = Map::new();
    object.insert("offers".to_string(), JsonValue::Array(offers));
    if let Some(start_after) = query.after(page).and_then(|next| next.query.start_after) {
        object.insert("nextStartAfter".to_string(), json!(base58(start_after)));
    }
    JsonValue::Object(object)
}

/// The result of a read, with a panic inside it turned into an error. The runtime re-raises a
/// panic of its worker on the calling thread, which is inside an `extern "C"` function: it
/// must not unwind into the host. Where panics abort (the iOS profiles) there is nothing to
/// catch and this costs nothing.
fn read_result(
    read: &str,
    call: impl FnOnce() -> Result<Option<JsonValue>, FFIError>,
) -> DashSDKResult {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(json) => json_result(json),
        Err(_) => DashSDKResult::error(
            FFIError::InternalError(format!("{read} panicked; nothing was sent")).into(),
        ),
    }
}

/// What one identity holds of a contract's fee shares, with the credits in the contract's owner
/// fee pot and what the shareholders were paid out of it.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `contract_id` - The contract's id, base58.
/// * `identity_id` - The identity's id, base58. It need not exist: one that does not holds
///   none.
///
/// # Returns
/// A JSON object, or no data when rs-sdk returns none:
///
/// ```json
/// {"contractId": "<base58>",
///  "holding": {"shares": 300000, "settledIndex": "12", "unclaimed": 0},
///  "potCredits": 400000, "paidOut": "12600000"}
/// ```
///
/// `holding` is absent for an identity that holds none, and `paidOut` for a contract that
/// declares no fee shares. `settledIndex` and `paidOut` are 128 bits wide and decimal strings.
/// A contract the network does not hold is an error on the node. Free the string with
/// `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` and `identity_id` must be valid pointers to NUL-terminated strings for the
///   duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_contract_get_fee_share_holding(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    identity_id: *const c_char,
) -> DashSDKResult {
    read_result("dash_sdk_contract_get_fee_share_holding", || unsafe {
        get_fee_share_holding_inner(sdk_handle, contract_id, identity_id)
    })
}

unsafe fn get_fee_share_holding_inner(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    identity_id: *const c_char,
) -> Result<Option<JsonValue>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let query = ContractFeeShareHoldingQuery {
        contract_id: required_identifier(contract_id, "contract_id")?,
        identity_id: required_identifier(identity_id, "identity_id")?,
    };
    let state = wrapper
        .runtime
        .try_block_on(ContractFeeShareHoldingState::fetch(&wrapper.sdk, query))??;
    Ok(state.as_ref().map(holding_state_json))
}

/// One page of the holders of a contract's fee shares, in identity id order. A holding with no
/// shares left and credits still to claim is listed too.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `contract_id` - The contract's id, base58.
/// * `start_after` - The page's `nextStartAfter` (base58) to continue after it; null for the
///   first page.
/// * `limit` - Null for the page cap of the network queried, or a pointer to the most holders
///   to return, passed as it is (0 included, which the node judges). A value above
///   `u16::MAX` is refused; the node refuses one above its cap.
///
/// # Returns
/// A JSON object, or no data when rs-sdk returns none:
///
/// ```json
/// {"holders": [{"identityId": "<base58>", "shares": 600000, "settledIndex": "12",
///               "unclaimed": 7200000}],
///  "nextStartAfter": "<base58>"}
/// ```
///
/// `nextStartAfter` is rs-sdk's cursor of the next page and is absent on a page that holds
/// fewer holders than the limit, which is the last. A full final page carries one, and the page
/// after it is empty. A contract that declares no fee shares has an empty page. Free the string
/// with `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` must be a valid pointer to a NUL-terminated string, and `start_after` null
///   or one, for the duration of the call.
/// - `limit` must be null or point to a readable `u32`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_contract_get_fee_share_holders(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    start_after: *const c_char,
    limit: *const u32,
) -> DashSDKResult {
    read_result("dash_sdk_contract_get_fee_share_holders", || unsafe {
        get_fee_share_holders_inner(sdk_handle, contract_id, start_after, limit)
    })
}

unsafe fn get_fee_share_holders_inner(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    start_after: *const c_char,
    limit: *const u32,
) -> Result<Option<JsonValue>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let contract_id = required_identifier(contract_id, "contract_id")?;
    let start_after = optional_identifier(start_after, "start_after")?;
    let limit = page_limit(limit)?;
    let mut query = ContractFeeShareHoldersPageQuery::new(contract_id, wrapper.sdk.version());
    if let Some(start_after) = start_after {
        query = query.with_start_after(start_after);
    }
    if let Some(limit) = limit {
        query = query.with_limit(limit);
    }
    let page = wrapper
        .runtime
        .try_block_on(ContractFeeShareHolding::fetch_many(&wrapper.sdk, query))??;
    Ok(Some(holders_json(&page, &query)))
}

/// One page of the open offers of a contract's fee shares for sale, in seller id order: the
/// only order the offers are stored in. No page is sorted by price, here or on the node, so the
/// cheapest offer is found by reading every page.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `contract_id` - The contract's id, base58.
/// * `start_after` - The page's `nextStartAfter` (base58) to continue after it; null for the
///   first page.
/// * `limit` - Null for the page cap of the network queried, or a pointer to the most offers to
///   return, passed as it is (0 included, which the node judges). A value above `u16::MAX` is
///   refused; the node refuses one above its cap.
///
/// # Returns
/// A JSON object, or no data when rs-sdk returns none:
///
/// ```json
/// {"offers": [{"sellerId": "<base58>", "shares": 200000, "pricePerShare": 1000}],
///  "nextStartAfter": "<base58>"}
/// ```
///
/// `nextStartAfter` is rs-sdk's cursor of the next page and is absent on a page that holds
/// fewer offers than the limit, which is the last. A contract that declares no fee shares, and
/// one nobody sells shares of, have an empty page. Free the string with `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` must be a valid pointer to a NUL-terminated string, and `start_after` null
///   or one, for the duration of the call.
/// - `limit` must be null or point to a readable `u32`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_contract_get_fee_share_offers(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    start_after: *const c_char,
    limit: *const u32,
) -> DashSDKResult {
    read_result("dash_sdk_contract_get_fee_share_offers", || unsafe {
        get_fee_share_offers_inner(sdk_handle, contract_id, start_after, limit)
    })
}

unsafe fn get_fee_share_offers_inner(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    start_after: *const c_char,
    limit: *const u32,
) -> Result<Option<JsonValue>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let contract_id = required_identifier(contract_id, "contract_id")?;
    let start_after = optional_identifier(start_after, "start_after")?;
    let limit = page_limit(limit)?;
    let mut query = ContractFeeShareOffersPageQuery::new(contract_id, wrapper.sdk.version());
    if let Some(start_after) = start_after {
        query = query.with_start_after(start_after);
    }
    if let Some(limit) = limit {
        query = query.with_limit(limit);
    }
    let page = wrapper
        .runtime
        .try_block_on(ContractFeeShareOffer::fetch_many(&wrapper.sdk, query))??;
    Ok(Some(offers_json(&page, &query)))
}

/// The offer one identity has open of a contract's fee shares, proved either way
/// (`Sdk::fetch_contract_fee_share_offer`).
///
/// The offer is what the network held when it answered. Whoever buys from it names the price it
/// agrees to itself: nothing here agrees to a price in its name.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `contract_id` - The contract's id, base58.
/// * `seller_id` - The id of the identity whose offer is asked for, base58. It need not hold
///   shares.
///
/// # Returns
/// A JSON object, or no data when the seller has no offer (a contract that declares no fee
/// shares included):
///
/// ```json
/// {"sellerId": "<base58>", "shares": 200000, "pricePerShare": 1000}
/// ```
///
/// Free the string with `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` and `seller_id` must be valid pointers to NUL-terminated strings for the
///   duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_contract_get_fee_share_offer(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    seller_id: *const c_char,
) -> DashSDKResult {
    read_result("dash_sdk_contract_get_fee_share_offer", || unsafe {
        get_fee_share_offer_inner(sdk_handle, contract_id, seller_id)
    })
}

unsafe fn get_fee_share_offer_inner(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    seller_id: *const c_char,
) -> Result<Option<JsonValue>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let contract_id = required_identifier(contract_id, "contract_id")?;
    let seller_id = required_identifier(seller_id, "seller_id")?;
    let offer = wrapper.runtime.try_block_on(
        wrapper
            .sdk
            .fetch_contract_fee_share_offer(contract_id, seller_id),
    )??;
    Ok(offer
        .as_ref()
        .map(|offer| open_offer_json(seller_id, offer)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use crate::{
        dash_sdk_error_free, dash_sdk_string_free, DashSDKErrorCode, DashSDKResultDataType,
    };
    use std::ffi::{CStr, CString};
    use std::future::Future;
    use std::pin::Pin;

    fn id(seed: u8) -> Identifier {
        Identifier::new([seed; 32])
    }

    fn b58(seed: u8) -> String {
        base58(id(seed))
    }

    fn c_b58(seed: u8) -> CString {
        CString::new(b58(seed)).expect("no NUL")
    }

    /// `result` failed with `InvalidParameter`; its error is freed.
    unsafe fn assert_invalid_parameter(result: DashSDKResult) {
        assert!(result.data.is_null());
        assert!(!result.error.is_null());
        let code = (*result.error).code;
        dash_sdk_error_free(result.error);
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
    }

    /// A mock SDK handle on which `register` sets the answers.
    fn mock_handle_answering(
        register: impl FnOnce(&mut SDKWrapper) -> Pin<Box<dyn Future<Output = ()> + '_>>,
    ) -> *mut SDKHandle {
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        // Registering expectations is async, and the FFI entry point spins up its own runtime
        // and blocks on it, so this runtime must be gone by the time it runs.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(register(&mut wrapper));
        drop(setup_runtime);
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    /// The JSON a successful call returned; the string is freed with `dash_sdk_string_free`.
    unsafe fn json_of(result: DashSDKResult) -> JsonValue {
        assert!(result.error.is_null(), "the call must succeed");
        assert_eq!(result.data_type, DashSDKResultDataType::String);
        let json: JsonValue = serde_json::from_str(
            CStr::from_ptr(result.data as *const c_char)
                .to_str()
                .expect("UTF-8"),
        )
        .expect("JSON");
        dash_sdk_string_free(result.data as *mut c_char);
        json
    }

    fn holding(shares: u32) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index: u128::from(u64::MAX) + 1,
            unclaimed: u64::MAX,
        }
    }

    /// Every read refuses a null SDK handle and a null or non-base58 id before anything reaches
    /// the network: the mock SDK holds no expectation, so a request would fail differently.
    #[test]
    fn should_refuse_a_null_handle_or_a_missing_or_malformed_id_before_any_request() {
        let handle = create_mock_sdk_handle();
        let id = c_b58(4);
        let not_base58 = CString::new("not base58: 0OIl").expect("no NUL");
        let too_many = u32::from(u16::MAX) + 1;
        unsafe {
            for (sdk, bad_id) in [
                (std::ptr::null(), id.as_ptr()),
                (handle as *const SDKHandle, std::ptr::null()),
                (handle as *const SDKHandle, not_base58.as_ptr()),
            ] {
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_holding(
                    sdk,
                    bad_id,
                    id.as_ptr(),
                ));
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_holding(
                    sdk,
                    id.as_ptr(),
                    bad_id,
                ));
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_holders(
                    sdk,
                    bad_id,
                    std::ptr::null(),
                    std::ptr::null(),
                ));
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_offers(
                    sdk,
                    bad_id,
                    std::ptr::null(),
                    std::ptr::null(),
                ));
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_offer(
                    sdk,
                    bad_id,
                    id.as_ptr(),
                ));
                assert_invalid_parameter(dash_sdk_contract_get_fee_share_offer(
                    sdk,
                    id.as_ptr(),
                    bad_id,
                ));
            }
            // A malformed cursor, and a limit no rs-sdk page query can carry.
            assert_invalid_parameter(dash_sdk_contract_get_fee_share_holders(
                handle,
                id.as_ptr(),
                not_base58.as_ptr(),
                std::ptr::null(),
            ));
            assert_invalid_parameter(dash_sdk_contract_get_fee_share_offers(
                handle,
                id.as_ptr(),
                not_base58.as_ptr(),
                std::ptr::null(),
            ));
            assert_invalid_parameter(dash_sdk_contract_get_fee_share_holders(
                handle,
                id.as_ptr(),
                std::ptr::null(),
                &too_many,
            ));
            assert_invalid_parameter(dash_sdk_contract_get_fee_share_offers(
                handle,
                id.as_ptr(),
                std::ptr::null(),
                &too_many,
            ));
            destroy_mock_sdk_handle(handle);
        }
    }

    /// The values 128 bits wide are decimal strings, and a credit amount up to the last value
    /// 64 bits hold is a JSON integer.
    #[test]
    fn should_write_a_holding_state_with_its_wide_values_as_decimal_strings() {
        let state = ContractFeeShareHoldingState {
            contract_id: id(1),
            holding: Some(holding(300_000)),
            pot_credits: u64::MAX,
            paid_out: Some(u128::MAX),
        };
        assert_eq!(
            holding_state_json(&state),
            json!({
                "contractId": b58(1),
                "holding": {
                    "shares": 300_000,
                    "settledIndex": "18446744073709551616",
                    "unclaimed": u64::MAX,
                },
                "potCredits": u64::MAX,
                "paidOut": "340282366920938463463374607431768211455",
            })
        );
        // An identity without a holding on a contract without fee shares: neither is written.
        assert_eq!(
            holding_state_json(&ContractFeeShareHoldingState {
                contract_id: id(1),
                holding: None,
                pot_credits: 7,
                paid_out: None,
            }),
            json!({"contractId": b58(1), "potCredits": 7})
        );
    }

    /// A panic inside a read comes back as an error of the read, never as an unwind into the
    /// host, and it says that a read sends nothing.
    #[test]
    fn should_turn_a_panic_inside_a_read_into_an_error() {
        let result = read_result("dash_sdk_contract_get_fee_share_holders", || {
            panic!("the worker panicked")
        });
        assert!(result.data.is_null());
        assert!(!result.error.is_null());
        unsafe {
            let (code, message) = (
                (*result.error).code,
                CStr::from_ptr((*result.error).message)
                    .to_string_lossy()
                    .into_owned(),
            );
            dash_sdk_error_free(result.error);
            assert_eq!(code, DashSDKErrorCode::InternalError);
            assert!(
                message.contains("dash_sdk_contract_get_fee_share_holders panicked"),
                "{message}"
            );
        }
    }

    /// A holder's row and an open offer's row are the shared holding and offer objects with
    /// their id beside them: the platform wallet FFI writes the same objects for a write.
    #[test]
    fn should_write_rows_as_the_shared_objects_with_their_id() {
        let held = holding(5);
        let mut row = contract_fee_share_holding_json(&held);
        row["identityId"] = json!(b58(7));
        assert_eq!(
            with_id(contract_fee_share_holding_json(&held), "identityId", id(7)),
            row
        );
        let offer = ContractFeeShareOffer {
            shares: 3,
            price_per_share: u64::MAX,
        };
        assert_eq!(
            contract_fee_share_offer_json(&offer),
            json!({"shares": 3, "pricePerShare": u64::MAX})
        );
        assert_eq!(
            open_offer_json(id(7), &offer),
            json!({"sellerId": b58(7), "shares": 3, "pricePerShare": u64::MAX})
        );
    }

    #[test]
    fn should_return_one_identitys_holding_state() {
        let handle = mock_handle_answering(|wrapper| {
            Box::pin(async move {
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch(
                        ContractFeeShareHoldingQuery {
                            contract_id: id(1),
                            identity_id: id(2),
                        },
                        Some(ContractFeeShareHoldingState {
                            contract_id: id(1),
                            holding: Some(ContractFeeShareHolding {
                                shares: 300_000,
                                settled_index: 12,
                                unclaimed: 0,
                            }),
                            pot_credits: 400_000,
                            paid_out: Some(12_600_000),
                        }),
                    )
                    .await
                    .expect("register the holding state");
            })
        });
        let (contract, identity) = (c_b58(1), c_b58(2));
        unsafe {
            let json = json_of(dash_sdk_contract_get_fee_share_holding(
                handle,
                contract.as_ptr(),
                identity.as_ptr(),
            ));
            assert_eq!(
                json,
                json!({
                    "contractId": b58(1),
                    "holding": {"shares": 300_000, "settledIndex": "12", "unclaimed": 0},
                    "potCredits": 400_000,
                    "paidOut": "12600000",
                })
            );
            destroy_mock_sdk_handle(handle);
        }
    }

    /// A full page read after a cursor with a limit comes back in the order it came in, with
    /// rs-sdk's cursor of the next page.
    #[test]
    fn should_return_a_holders_page_after_a_cursor_with_its_next_cursor() {
        let handle = mock_handle_answering(|wrapper| {
            Box::pin(async move {
                let query = ContractFeeShareHoldersPageQuery::new(id(1), wrapper.sdk.version())
                    .with_start_after(id(3))
                    .with_limit(2);
                let page: ContractFeeShareHolders =
                    [(id(5), Some(holding(5))), (id(9), Some(holding(9)))]
                        .into_iter()
                        .collect();
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many(query, Some(page))
                    .await
                    .expect("register the holders");
            })
        });
        let (contract, cursor) = (c_b58(1), c_b58(3));
        let limit = 2u32;
        unsafe {
            let json = json_of(dash_sdk_contract_get_fee_share_holders(
                handle,
                contract.as_ptr(),
                cursor.as_ptr(),
                &limit,
            ));
            assert_eq!(
                json,
                json!({
                    "holders": [
                        {"identityId": b58(5), "shares": 5,
                         "settledIndex": "18446744073709551616", "unclaimed": u64::MAX},
                        {"identityId": b58(9), "shares": 9,
                         "settledIndex": "18446744073709551616", "unclaimed": u64::MAX},
                    ],
                    "nextStartAfter": b58(9),
                })
            );
            destroy_mock_sdk_handle(handle);
        }
    }

    /// A page shorter than the limit is the last and carries no cursor. The offers come in
    /// seller order whatever their prices are.
    #[test]
    fn should_return_the_last_offers_page_in_seller_order_without_a_cursor() {
        let handle = mock_handle_answering(|wrapper| {
            Box::pin(async move {
                let query = ContractFeeShareOffersPageQuery::new(id(1), wrapper.sdk.version());
                let page: ContractFeeShareOffers = [
                    (
                        id(3),
                        Some(ContractFeeShareOffer {
                            shares: 200_000,
                            price_per_share: u64::MAX,
                        }),
                    ),
                    (
                        id(5),
                        Some(ContractFeeShareOffer {
                            shares: 1,
                            price_per_share: 1,
                        }),
                    ),
                ]
                .into_iter()
                .collect();
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many(query, Some(page))
                    .await
                    .expect("register the offers");
            })
        });
        let contract = c_b58(1);
        unsafe {
            let json = json_of(dash_sdk_contract_get_fee_share_offers(
                handle,
                contract.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            ));
            assert_eq!(
                json,
                json!({
                    "offers": [
                        {"sellerId": b58(3), "shares": 200_000, "pricePerShare": u64::MAX},
                        {"sellerId": b58(5), "shares": 1, "pricePerShare": 1},
                    ],
                })
            );
            destroy_mock_sdk_handle(handle);
        }
    }

    /// The offer asked for is the seller's own: the page of one that holds a later seller's
    /// offer answers with no data.
    #[test]
    fn should_return_a_sellers_own_offer_and_no_data_for_a_later_sellers() {
        let offer = ContractFeeShareOffer {
            shares: 200_000,
            price_per_share: 1_000,
        };
        let handle = mock_handle_answering(|wrapper| {
            Box::pin(async move {
                for (seller, answered_by) in [(3, 3), (4, 9)] {
                    let page: ContractFeeShareOffers =
                        [(id(answered_by), Some(offer))].into_iter().collect();
                    wrapper
                        .sdk
                        .mock()
                        .expect_fetch_many(
                            ContractFeeShareOffersPageQuery::of_seller(id(1), id(seller)),
                            Some(page),
                        )
                        .await
                        .expect("register the offer");
                }
            })
        });
        let (contract, seller, other) = (c_b58(1), c_b58(3), c_b58(4));
        unsafe {
            let json = json_of(dash_sdk_contract_get_fee_share_offer(
                handle,
                contract.as_ptr(),
                seller.as_ptr(),
            ));
            assert_eq!(
                json,
                json!({"sellerId": b58(3), "shares": 200_000, "pricePerShare": 1_000})
            );
            let none =
                dash_sdk_contract_get_fee_share_offer(handle, contract.as_ptr(), other.as_ptr());
            assert!(none.error.is_null());
            assert!(none.data.is_null());
            destroy_mock_sdk_handle(handle);
        }
    }
}
