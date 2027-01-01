//! FFI binding for `IdentityWallet::token_update_config_and_refresh_with_external_signer`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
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
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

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
/// The first `change_item_tag` of the items that carry an
/// `AuthorizedActionTakers`; see [`ACTION_TAKERS_ITEMS`].
const TAG_FIRST_ACTION_TAKERS_ITEM: u8 = 6;
/// `change_item_tag` for `TokenConfigurationChangeItem::Conventions`.
const TAG_CONVENTIONS: u8 = 32;
/// `change_item_tag` for `TokenConfigurationChangeItem::PerpetualDistribution`.
const TAG_PERPETUAL_DISTRIBUTION: u8 = 33;

/// A `TokenConfigurationChangeItem` variant that carries an
/// `AuthorizedActionTakers`.
type ActionTakersItem = fn(AuthorizedActionTakers) -> TokenConfigurationChangeItem;

/// The change items whose value is an `AuthorizedActionTakers`, in the order
/// dpp declares them. The item at index `i` has `change_item_tag`
/// `TAG_FIRST_ACTION_TAKERS_ITEM + i`, so the tags run from 6 to 31. The tags
/// are shared with the Swift and Kotlin hosts: an item added later goes at
/// the end, and none is reordered or removed.
///
/// An item without a suffix (`Freeze`) or ending in `ControlGroup` names who
/// may perform or change the thing; the `AdminGroup` item names who may
/// change that rule.
const ACTION_TAKERS_ITEMS: [(&str, ActionTakersItem); 26] = [
    (
        "ConventionsControlGroup",
        TokenConfigurationChangeItem::ConventionsControlGroup,
    ),
    (
        "ConventionsAdminGroup",
        TokenConfigurationChangeItem::ConventionsAdminGroup,
    ),
    (
        "MaxSupplyControlGroup",
        TokenConfigurationChangeItem::MaxSupplyControlGroup,
    ),
    (
        "MaxSupplyAdminGroup",
        TokenConfigurationChangeItem::MaxSupplyAdminGroup,
    ),
    (
        "PerpetualDistributionControlGroup",
        TokenConfigurationChangeItem::PerpetualDistributionControlGroup,
    ),
    (
        "PerpetualDistributionAdminGroup",
        TokenConfigurationChangeItem::PerpetualDistributionAdminGroup,
    ),
    (
        "NewTokensDestinationIdentityControlGroup",
        TokenConfigurationChangeItem::NewTokensDestinationIdentityControlGroup,
    ),
    (
        "NewTokensDestinationIdentityAdminGroup",
        TokenConfigurationChangeItem::NewTokensDestinationIdentityAdminGroup,
    ),
    (
        "MintingAllowChoosingDestinationControlGroup",
        TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup,
    ),
    (
        "MintingAllowChoosingDestinationAdminGroup",
        TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup,
    ),
    ("ManualMinting", TokenConfigurationChangeItem::ManualMinting),
    (
        "ManualMintingAdminGroup",
        TokenConfigurationChangeItem::ManualMintingAdminGroup,
    ),
    ("ManualBurning", TokenConfigurationChangeItem::ManualBurning),
    (
        "ManualBurningAdminGroup",
        TokenConfigurationChangeItem::ManualBurningAdminGroup,
    ),
    ("Freeze", TokenConfigurationChangeItem::Freeze),
    (
        "FreezeAdminGroup",
        TokenConfigurationChangeItem::FreezeAdminGroup,
    ),
    ("Unfreeze", TokenConfigurationChangeItem::Unfreeze),
    (
        "UnfreezeAdminGroup",
        TokenConfigurationChangeItem::UnfreezeAdminGroup,
    ),
    (
        "DestroyFrozenFunds",
        TokenConfigurationChangeItem::DestroyFrozenFunds,
    ),
    (
        "DestroyFrozenFundsAdminGroup",
        TokenConfigurationChangeItem::DestroyFrozenFundsAdminGroup,
    ),
    (
        "EmergencyAction",
        TokenConfigurationChangeItem::EmergencyAction,
    ),
    (
        "EmergencyActionAdminGroup",
        TokenConfigurationChangeItem::EmergencyActionAdminGroup,
    ),
    (
        "MarketplaceTradeModeControlGroup",
        TokenConfigurationChangeItem::MarketplaceTradeModeControlGroup,
    ),
    (
        "MarketplaceTradeModeAdminGroup",
        TokenConfigurationChangeItem::MarketplaceTradeModeAdminGroup,
    ),
    (
        "MinimumPoolNotesForOutgoingControlGroup",
        TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingControlGroup,
    ),
    (
        "MinimumPoolNotesForOutgoingAdminGroup",
        TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingAdminGroup,
    ),
];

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
        TAG_CONVENTIONS => {
            let (item, field) = ("Conventions", "conventions");
            // Through text, like the action takers: dpp tags the value and
            // each localization by `$formatVersion`.
            let conventions = payload_field(payload_json, item, field)?.to_string();
            let conventions: TokenConfigurationConvention = serde_json::from_str(&conventions)
                .map_err(|e| invalid_payload_field(item, field, e))?;
            Ok(TokenConfigurationChangeItem::Conventions(conventions))
        }
        TAG_PERPETUAL_DISTRIBUTION => {
            let (item, field) = ("PerpetualDistribution", "perpetualDistribution");
            // Through text, like the action takers: the distribution, its
            // interval type, its function and its recipient are all tagged.
            let distribution = payload_field(payload_json, item, field)?.to_string();
            let distribution: Option<TokenPerpetualDistribution> =
                serde_json::from_str(&distribution)
                    .map_err(|e| invalid_payload_field(item, field, e))?;
            Ok(TokenConfigurationChangeItem::PerpetualDistribution(
                distribution,
            ))
        }
        other => {
            let action_takers_item = other
                .checked_sub(TAG_FIRST_ACTION_TAKERS_ITEM)
                .and_then(|index| ACTION_TAKERS_ITEMS.get(usize::from(index)));
            match action_takers_item {
                Some((item, variant)) => {
                    Ok(variant(decode_action_takers_payload(payload_json, item)?))
                }
                None => Err(PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    format!("change_item_tag {other} is not a token configuration change item (the tags are 0 to 33)"),
                )),
            }
        }
    }
}

/// The `change_item_tag` and payload JSON text [`decode_change_item`] reads
/// back as `item`: what a host passes to
/// `platform_wallet_token_update_config_and_refresh` to co-sign a proposal of
/// `item`. Platform refuses a co-signature whose item differs from the
/// proposed one, so the two functions stay inverses.
///
/// `None` for `TokenConfigurationNoChange`, the one item without a tag.
pub(super) fn encode_change_item(
    item: &TokenConfigurationChangeItem,
) -> Result<Option<(u8, String)>, serde_json::Error> {
    let (tag, payload) = match item {
        TokenConfigurationChangeItem::TokenConfigurationNoChange => return Ok(None),
        TokenConfigurationChangeItem::MaxSupply(max_supply) => (
            TAG_MAX_SUPPLY,
            json!({ "newMaxSupply": max_supply.map(|amount| amount.to_string()) }).to_string(),
        ),
        TokenConfigurationChangeItem::MarketplaceTradeMode(mode) => (
            TAG_MARKETPLACE_TRADE_MODE,
            json!({ "tradeMode": serde_json::to_value(mode)? }).to_string(),
        ),
        TokenConfigurationChangeItem::NewTokensDestinationIdentity(identity) => (
            TAG_NEW_TOKENS_DESTINATION_IDENTITY,
            json!({ "identityId": serde_json::to_value(identity)? }).to_string(),
        ),
        TokenConfigurationChangeItem::MintingAllowChoosingDestination(allow) => (
            TAG_MINTING_ALLOW_CHOOSING_DESTINATION,
            json!({ "allow": allow }).to_string(),
        ),
        TokenConfigurationChangeItem::MainControlGroup(position) => (
            TAG_MAIN_CONTROL_GROUP,
            json!({ "groupPosition": position }).to_string(),
        ),
        TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing(minimum) => (
            TAG_MINIMUM_POOL_NOTES_FOR_OUTGOING,
            json!({ "minimumPoolNotes": minimum.to_string() }).to_string(),
        ),
        // The tagged values go in as the text dpp writes, like the decoder
        // reads them.
        TokenConfigurationChangeItem::Conventions(conventions) => (
            TAG_CONVENTIONS,
            format!(
                r#"{{"conventions":{}}}"#,
                serde_json::to_string(conventions)?
            ),
        ),
        TokenConfigurationChangeItem::PerpetualDistribution(distribution) => (
            TAG_PERPETUAL_DISTRIBUTION,
            format!(
                r#"{{"perpetualDistribution":{}}}"#,
                serde_json::to_string(distribution)?
            ),
        ),
        TokenConfigurationChangeItem::ConventionsControlGroup(takers)
        | TokenConfigurationChangeItem::ConventionsAdminGroup(takers)
        | TokenConfigurationChangeItem::MaxSupplyControlGroup(takers)
        | TokenConfigurationChangeItem::MaxSupplyAdminGroup(takers)
        | TokenConfigurationChangeItem::PerpetualDistributionControlGroup(takers)
        | TokenConfigurationChangeItem::PerpetualDistributionAdminGroup(takers)
        | TokenConfigurationChangeItem::NewTokensDestinationIdentityControlGroup(takers)
        | TokenConfigurationChangeItem::NewTokensDestinationIdentityAdminGroup(takers)
        | TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(takers)
        | TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(takers)
        | TokenConfigurationChangeItem::ManualMinting(takers)
        | TokenConfigurationChangeItem::ManualMintingAdminGroup(takers)
        | TokenConfigurationChangeItem::ManualBurning(takers)
        | TokenConfigurationChangeItem::ManualBurningAdminGroup(takers)
        | TokenConfigurationChangeItem::Freeze(takers)
        | TokenConfigurationChangeItem::FreezeAdminGroup(takers)
        | TokenConfigurationChangeItem::Unfreeze(takers)
        | TokenConfigurationChangeItem::UnfreezeAdminGroup(takers)
        | TokenConfigurationChangeItem::DestroyFrozenFunds(takers)
        | TokenConfigurationChangeItem::DestroyFrozenFundsAdminGroup(takers)
        | TokenConfigurationChangeItem::EmergencyAction(takers)
        | TokenConfigurationChangeItem::EmergencyActionAdminGroup(takers)
        | TokenConfigurationChangeItem::MarketplaceTradeModeControlGroup(takers)
        | TokenConfigurationChangeItem::MarketplaceTradeModeAdminGroup(takers)
        | TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingControlGroup(takers)
        | TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingAdminGroup(takers) => {
            // The tag comes from the item's place in `ACTION_TAKERS_ITEMS`,
            // the one list the decoder reads too.
            let index = ACTION_TAKERS_ITEMS
                .iter()
                .position(|(_, variant)| variant(*takers) == *item);
            let Some(tag) = index
                .and_then(|index| u8::try_from(index).ok())
                .and_then(|index| TAG_FIRST_ACTION_TAKERS_ITEM.checked_add(index))
            else {
                return Ok(None);
            };
            (
                tag,
                format!(r#"{{"actionTakers":{}}}"#, serde_json::to_string(takers)?),
            )
        }
    };
    Ok(Some((tag, payload)))
}

/// Decode `{"actionTakers":<takers>}` for change item `item`, where
/// `<takers>` is dpp's JSON form of an `AuthorizedActionTakers`:
/// `{"$type":"noOne"}`, `{"$type":"contractOwner"}`, `{"$type":"mainGroup"}`,
/// `{"$type":"identity","identity":"<base58>"}` or
/// `{"$type":"group","position":<u16>}`.
///
/// Whether the takers may be set (the rule allows `noOne`, the identity or
/// group exists, the signer administers the rule) is Platform's decision.
unsafe fn decode_action_takers_payload(
    payload_json: *const c_char,
    item: &str,
) -> Result<AuthorizedActionTakers, PlatformWalletFFIResult> {
    let field = "actionTakers";
    // Through text, not `serde_json::from_value`: dpp's deserializer for the
    // tagged form is written against a JSON text.
    let takers = payload_field(payload_json, item, field)?.to_string();
    serde_json::from_str(&takers).map_err(|e| invalid_payload_field(item, field, e))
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

/// Decode `{"tradeMode":"Tradeable"}` or `{"tradeMode":"NotTradeable"}`, the
/// names dpp gives the modes in a contract's JSON. Whether the token may take
/// the mode is Platform's decision, not made here.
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
                    PlatformWalletFFIResult::handback_failure(
                        PlatformWalletFFIResultCode::ErrorSerialization,
                        format!("Failed to convert the contract to its serialization format: {e}"),
                    )
                })?;
            json!({
                "outcome": "applied",
                "contract": paid_output(
                    serde_json::to_value(&format),
                    PlatformWalletFFIResultCode::ErrorSerialization,
                    "Failed to write the contract as JSON",
                )?,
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
/// - `1`, marketplace trade mode: `{"tradeMode":"Tradeable"}` or
///   `{"tradeMode":"NotTradeable"}`.
/// - `2`, new tokens destination identity: `{"identityId":"<base58>"}`, or
///   `{"identityId":null}` to remove it.
/// - `3`, minting allow choosing destination: `{"allow":true}` or
///   `{"allow":false}`.
/// - `4`, main control group: `{"groupPosition":<u16>}`, or
///   `{"groupPosition":null}` to remove it.
/// - `5`, minimum pool notes for outgoing: `{"minimumPoolNotes":"<u64>"}`.
/// - `6` to `31`, who may perform or change a thing and who may change that
///   rule, in the order of `ACTION_TAKERS_ITEMS`: pass
///   `{"actionTakers":<takers>}`, where `<takers>` is one of
///   `{"$type":"noOne"}`, `{"$type":"contractOwner"}`,
///   `{"$type":"mainGroup"}`, `{"$type":"identity","identity":"<base58>"}`
///   or `{"$type":"group","position":<u16>}`.
/// - `32`, conventions (the token's names by language code and its
///   decimals): `{"conventions":<conventions>}`, where `<conventions>` is
///   dpp's JSON form of a `TokenConfigurationConvention`. The change replaces
///   every localization and the decimals at once, for example
///   `{"conventions":{"$formatVersion":"0","localizations":{"en":{"$formatVersion":"0","shouldCapitalize":true,"singularForm":"Token","pluralForm":"Tokens"}},"decimals":8}}`.
///   dpp's form gives `localizations` (none) and `decimals` (8) defaults, so
///   a host that means a value sends it.
/// - `33`, perpetual distribution: `{"perpetualDistribution":<distribution>}`,
///   where `<distribution>` is dpp's JSON form of a
///   `TokenPerpetualDistribution`, or `{"perpetualDistribution":null}` to
///   remove it, for example
///   `{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":1000,"function":{"$type":"fixedAmount","amount":100}},"distributionRecipient":{"$type":"contractOwner"}}}`.
///   At protocol version 16 Platform refuses every change of this item,
///   removal included, as an unsupported feature (consensus code 10006).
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
    guarded_write(
        "platform_wallet_token_update_config_and_refresh",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            token_update_config_and_refresh(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                change_item_tag,
                change_item_payload_json,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                signer_handle,
                out_json,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_token_update_config_and_refresh`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_token_update_config_and_refresh_with_wait_result(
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
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_token_update_config_and_refresh",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            token_update_config_and_refresh(
                wallet_handle,
                identity_id,
                token_contract_id,
                token_position,
                change_item_tag,
                change_item_payload_json,
                public_note,
                group_info_kind,
                group_info_position,
                group_info_action_id,
                group_info_action_is_proposer,
                signer_handle,
                out_json,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_token_update_config_and_refresh`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn token_update_config_and_refresh(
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
    evidence: &mut WaitEvidence,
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
    let outcome = keep(evidence, unwrap_result_or_return!(result));
    // The update already went through: every failure to hand its outcome
    // back is a handback failure (`outcome_json` too).
    let value = unwrap_result_or_return!(outcome_json(outcome, platform_version));
    let serialized = unwrap_result_or_return!(paid_output(
        serde_json::to_string(&value),
        PlatformWalletFFIResultCode::ErrorSerialization,
        "Failed to serialize the update outcome"
    ));
    *out_json = unwrap_result_or_return!(paid_output_c_string(
        serialized,
        "The update outcome JSON contained an interior NUL"
    ));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::associated_token::token_configuration_convention::v0::TokenConfigurationConventionV0;
    use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
    use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
    use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
    use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use std::collections::BTreeMap;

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
            for (name, mode) in [
                ("Tradeable", TokenTradeMode::Tradeable),
                ("NotTradeable", TokenTradeMode::NotTradeable),
            ] {
                let payload = cstr(&format!(r#"{{"tradeMode":"{name}"}}"#));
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
    fn should_decode_every_action_takers_item_under_its_tag() {
        let expected: [TokenConfigurationChangeItem; 26] = [
            TokenConfigurationChangeItem::ConventionsControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::MaxSupplyControlGroup(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::MaxSupplyAdminGroup(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::PerpetualDistributionControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::PerpetualDistributionAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::NewTokensDestinationIdentityControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::NewTokensDestinationIdentityAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::ManualMinting(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::ManualMintingAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::ManualBurning(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::ManualBurningAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::Freeze(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::FreezeAdminGroup(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::Unfreeze(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::UnfreezeAdminGroup(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::DestroyFrozenFunds(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::DestroyFrozenFundsAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::EmergencyAction(AuthorizedActionTakers::MainGroup),
            TokenConfigurationChangeItem::EmergencyActionAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MarketplaceTradeModeControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MarketplaceTradeModeAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingControlGroup(
                AuthorizedActionTakers::MainGroup,
            ),
            TokenConfigurationChangeItem::MinimumPoolNotesForOutgoingAdminGroup(
                AuthorizedActionTakers::MainGroup,
            ),
        ];
        unsafe {
            let payload = cstr(r#"{"actionTakers":{"$type":"mainGroup"}}"#);
            for (tag, expected) in (6u8..=31).zip(expected) {
                assert_eq!(
                    decode_change_item(tag, payload.as_ptr()).unwrap(),
                    expected,
                    "tag {tag}"
                );
            }
        }
    }

    #[test]
    fn should_decode_every_form_of_action_takers() {
        let identity = Identifier::from([7u8; 32]);
        let identity_payload = format!(
            r#"{{"actionTakers":{{"$type":"identity","identity":"{}"}}}}"#,
            identity.to_string(Encoding::Base58)
        );
        unsafe {
            for (payload, takers) in [
                (
                    r#"{"actionTakers":{"$type":"noOne"}}"#,
                    AuthorizedActionTakers::NoOne,
                ),
                (
                    r#"{"actionTakers":{"$type":"contractOwner"}}"#,
                    AuthorizedActionTakers::ContractOwner,
                ),
                (
                    r#"{"actionTakers":{"$type":"mainGroup"}}"#,
                    AuthorizedActionTakers::MainGroup,
                ),
                (
                    identity_payload.as_str(),
                    AuthorizedActionTakers::Identity(identity),
                ),
                (
                    r#"{"actionTakers":{"$type":"group","position":65535}}"#,
                    AuthorizedActionTakers::Group(65535),
                ),
            ] {
                let c_payload = cstr(payload);
                assert_eq!(
                    decode_change_item(TAG_FIRST_ACTION_TAKERS_ITEM + 14, c_payload.as_ptr())
                        .unwrap(),
                    TokenConfigurationChangeItem::Freeze(takers),
                    "{payload}"
                );
            }
        }
    }

    #[test]
    fn should_refuse_an_action_takers_payload_it_cannot_read() {
        unsafe {
            for payload in [
                r#"{}"#,
                r#"{"actionTakers":null}"#,
                r#"{"actionTakers":"contractOwner"}"#,
                r#"{"actionTakers":{}}"#,
                r#"{"actionTakers":{"$type":"everyone"}}"#,
                r#"{"actionTakers":{"$type":"identity"}}"#,
                r#"{"actionTakers":{"$type":"identity","identity":"not an identifier"}}"#,
                r#"{"actionTakers":{"$type":"group"}}"#,
                r#"{"actionTakers":{"$type":"group","position":65536}}"#,
            ] {
                let c_payload = cstr(payload);
                for tag in [6u8, 31] {
                    match decode_change_item(tag, c_payload.as_ptr()) {
                        Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                        other => panic!(
                            "tag {tag} {payload}: expected ErrorInvalidParameter, got {other:?}"
                        ),
                    }
                }
            }
        }
    }

    #[test]
    fn should_refuse_a_null_or_malformed_action_takers_payload() {
        unsafe {
            for tag in [6u8, 31] {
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

    fn localization(
        capitalize: bool,
        singular: &str,
        plural: &str,
    ) -> TokenConfigurationLocalization {
        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
            should_capitalize: capitalize,
            singular_form: singular.to_string(),
            plural_form: plural.to_string(),
        })
    }

    fn conventions() -> TokenConfigurationConvention {
        TokenConfigurationConvention::V0(TokenConfigurationConventionV0 {
            localizations: BTreeMap::from([
                ("en".to_string(), localization(true, "Token", "Tokens")),
                ("pl".to_string(), localization(false, "żeton", "żetony")),
            ]),
            decimals: 2,
        })
    }

    #[test]
    fn should_decode_conventions_under_tag_32() {
        // The payload `TokenConfigChange.conventions` writes in the Swift SDK
        // (`TokenConfigUpdateDecodingTests`), character for character.
        let payload = cstr(
            r#"{"conventions":{"$formatVersion":"0","decimals":2,"localizations":{"en":{"$formatVersion":"0","pluralForm":"Tokens","shouldCapitalize":true,"singularForm":"Token"},"pl":{"$formatVersion":"0","pluralForm":"żetony","shouldCapitalize":false,"singularForm":"żeton"}}}}"#,
        );
        unsafe {
            assert_eq!(
                decode_change_item(TAG_CONVENTIONS, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::Conventions(conventions())
            );
        }
    }

    #[test]
    fn should_decode_the_conventions_json_dpp_writes() {
        let conventions = conventions();
        let payload = cstr(&format!(
            r#"{{"conventions":{}}}"#,
            serde_json::to_string(&conventions).unwrap()
        ));
        unsafe {
            assert_eq!(
                decode_change_item(TAG_CONVENTIONS, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::Conventions(conventions)
            );
        }
    }

    /// One distribution function of each of dpp's nine shapes, with a value
    /// past 2^53 where the shape holds a `u64`.
    fn distribution_functions() -> Vec<DistributionFunction> {
        vec![
            DistributionFunction::FixedAmount { amount: u64::MAX },
            DistributionFunction::Random { min: 10, max: 100 },
            DistributionFunction::StepDecreasingAmount {
                step_count: 10,
                decrease_per_interval_numerator: 1,
                decrease_per_interval_denominator: 2,
                start_decreasing_offset: Some(5),
                max_interval_count: None,
                distribution_start_amount: 1_000,
                trailing_distribution_interval_amount: 1,
                min_value: Some(1),
            },
            DistributionFunction::Stepwise(BTreeMap::from([(0, 100), (100, 50)])),
            DistributionFunction::Linear {
                a: -2,
                d: 1,
                start_step: None,
                starting_amount: 1_000,
                min_value: Some(10),
                max_value: None,
            },
            DistributionFunction::Polynomial {
                a: 2,
                d: 1,
                m: 2,
                n: 1,
                o: -1,
                start_moment: Some(3),
                b: 10,
                min_value: None,
                max_value: Some(1_000),
            },
            DistributionFunction::Exponential {
                a: 2,
                d: 1,
                m: -1,
                n: 2,
                o: 0,
                start_moment: None,
                b: 10,
                min_value: Some(1),
                max_value: None,
            },
            DistributionFunction::Logarithmic {
                a: 3,
                d: 1,
                m: 1,
                n: 1,
                o: 1,
                start_moment: None,
                b: 10,
                min_value: None,
                max_value: None,
            },
            DistributionFunction::InvertedLogarithmic {
                a: -3,
                d: 1,
                m: 1,
                n: 100,
                o: 1,
                start_moment: Some(1),
                b: 10,
                min_value: Some(1),
                max_value: Some(100),
            },
        ]
    }

    #[test]
    fn should_decode_every_shape_of_perpetual_distribution() {
        let recipients = [
            TokenDistributionRecipient::ContractOwner,
            TokenDistributionRecipient::Identity(Identifier::from([7u8; 32])),
            TokenDistributionRecipient::EvonodesByParticipation,
        ];
        let mut decoded = 0;
        for function in distribution_functions() {
            let distribution_types = [
                RewardDistributionType::BlockBasedDistribution {
                    interval: u64::MAX,
                    function: function.clone(),
                },
                RewardDistributionType::TimeBasedDistribution {
                    interval: 3_600_000,
                    function: function.clone(),
                },
                RewardDistributionType::EpochBasedDistribution {
                    interval: u16::MAX,
                    function: function.clone(),
                },
            ];
            for distribution_type in distribution_types {
                for distribution_recipient in recipients {
                    let distribution =
                        TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                            distribution_type: distribution_type.clone(),
                            distribution_recipient,
                        });
                    // The JSON dpp itself writes for the distribution.
                    let payload = format!(
                        r#"{{"perpetualDistribution":{}}}"#,
                        serde_json::to_string(&distribution).unwrap()
                    );
                    let c_payload = cstr(&payload);
                    unsafe {
                        assert_eq!(
                            decode_change_item(TAG_PERPETUAL_DISTRIBUTION, c_payload.as_ptr())
                                .unwrap(),
                            TokenConfigurationChangeItem::PerpetualDistribution(Some(distribution)),
                            "{payload}"
                        );
                    }
                    decoded += 1;
                }
            }
        }
        assert_eq!(decoded, 9 * 3 * 3);
    }

    #[test]
    fn should_decode_the_perpetual_distribution_payloads_of_the_documentation() {
        let identity = Identifier::from([7u8; 32]);
        let stepwise = format!(
            r#"{{"perpetualDistribution":{{"$formatVersion":"0","distributionType":{{"$type":"epochBasedDistribution","interval":1,"function":{{"$type":"stepwise","0":100,"100":50}}}},"distributionRecipient":{{"$type":"identity","identity":"{}"}}}}}}"#,
            identity.to_string(Encoding::Base58)
        );
        unsafe {
            let payload = cstr(
                r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":1000,"function":{"$type":"fixedAmount","amount":100}},"distributionRecipient":{"$type":"contractOwner"}}}"#,
            );
            assert_eq!(
                decode_change_item(TAG_PERPETUAL_DISTRIBUTION, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::PerpetualDistribution(Some(
                    TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                        distribution_type: RewardDistributionType::BlockBasedDistribution {
                            interval: 1000,
                            function: DistributionFunction::FixedAmount { amount: 100 },
                        },
                        distribution_recipient: TokenDistributionRecipient::ContractOwner,
                    })
                ))
            );

            let payload = cstr(&stepwise);
            assert_eq!(
                decode_change_item(TAG_PERPETUAL_DISTRIBUTION, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::PerpetualDistribution(Some(
                    TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                        distribution_type: RewardDistributionType::EpochBasedDistribution {
                            interval: 1,
                            function: DistributionFunction::Stepwise(BTreeMap::from([
                                (0, 100),
                                (100, 50)
                            ])),
                        },
                        distribution_recipient: TokenDistributionRecipient::Identity(identity),
                    })
                ))
            );
        }
    }

    #[test]
    fn should_decode_the_removal_of_perpetual_distribution() {
        unsafe {
            let payload = cstr(r#"{"perpetualDistribution":null}"#);
            assert_eq!(
                decode_change_item(TAG_PERPETUAL_DISTRIBUTION, payload.as_ptr()).unwrap(),
                TokenConfigurationChangeItem::PerpetualDistribution(None)
            );
        }
    }

    #[test]
    fn should_refuse_a_conventions_or_distribution_payload_it_cannot_read() {
        unsafe {
            for (tag, payload) in [
                (TAG_CONVENTIONS, r#"{}"#),
                (TAG_CONVENTIONS, r#"{"conventions":null}"#),
                (TAG_CONVENTIONS, r#"{"conventions":"Token"}"#),
                (TAG_CONVENTIONS, r#"{"conventions":{}}"#),
                (
                    TAG_CONVENTIONS,
                    r#"{"conventions":{"$formatVersion":"9","localizations":{},"decimals":8}}"#,
                ),
                (
                    TAG_CONVENTIONS,
                    r#"{"conventions":{"$formatVersion":"0","localizations":{},"decimals":256}}"#,
                ),
                (
                    TAG_CONVENTIONS,
                    r#"{"conventions":{"$formatVersion":"0","localizations":{"en":{"$formatVersion":"0","shouldCapitalize":true,"singularForm":"Token"}},"decimals":8}}"#,
                ),
                (TAG_PERPETUAL_DISTRIBUTION, r#"{}"#),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{}}"#,
                ),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"weekly","interval":1,"function":{"$type":"fixedAmount","amount":1}},"distributionRecipient":{"$type":"contractOwner"}}}"#,
                ),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":-1,"function":{"$type":"fixedAmount","amount":1}},"distributionRecipient":{"$type":"contractOwner"}}}"#,
                ),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":1,"function":{"$type":"doubling","amount":1}},"distributionRecipient":{"$type":"contractOwner"}}}"#,
                ),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":1,"function":{"$type":"fixedAmount","amount":1}},"distributionRecipient":{"$type":"everyone"}}}"#,
                ),
                (
                    TAG_PERPETUAL_DISTRIBUTION,
                    r#"{"perpetualDistribution":{"$formatVersion":"0","distributionType":{"$type":"blockBasedDistribution","interval":1,"function":{"$type":"fixedAmount","amount":1}},"distributionRecipient":{"$type":"identity"}}}"#,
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
    fn should_refuse_a_null_or_malformed_conventions_or_distribution_payload() {
        unsafe {
            for tag in [TAG_CONVENTIONS, TAG_PERPETUAL_DISTRIBUTION] {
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

    /// `item` through the encoder and back through the decoder.
    fn encoded_and_decoded(item: &TokenConfigurationChangeItem) -> TokenConfigurationChangeItem {
        let (tag, payload) = encode_change_item(item)
            .unwrap()
            .unwrap_or_else(|| panic!("{item:?} has no tag"));
        let c_payload = cstr(&payload);
        unsafe { decode_change_item(tag, c_payload.as_ptr()) }
            .unwrap_or_else(|e| panic!("{item:?} as tag {tag} {payload}: {e:?}"))
    }

    #[test]
    fn should_encode_every_change_item_so_the_decoder_returns_it() {
        let identity = Identifier::from([7u8; 32]);
        let mut items = vec![
            TokenConfigurationChangeItem::MaxSupply(Some(u64::MAX)),
            TokenConfigurationChangeItem::MaxSupply(None),
            TokenConfigurationChangeItem::MarketplaceTradeMode(TokenTradeMode::NotTradeable),
            TokenConfigurationChangeItem::MarketplaceTradeMode(TokenTradeMode::Tradeable),
            TokenConfigurationChangeItem::NewTokensDestinationIdentity(Some(identity)),
            TokenConfigurationChangeItem::NewTokensDestinationIdentity(None),
            TokenConfigurationChangeItem::MintingAllowChoosingDestination(true),
            TokenConfigurationChangeItem::MintingAllowChoosingDestination(false),
            TokenConfigurationChangeItem::MainControlGroup(Some(u16::MAX)),
            TokenConfigurationChangeItem::MainControlGroup(None),
            TokenConfigurationChangeItem::MinimumPoolNotesForOutgoing(u64::MAX),
            TokenConfigurationChangeItem::Conventions(conventions()),
            TokenConfigurationChangeItem::PerpetualDistribution(None),
        ];
        for function in distribution_functions() {
            items.push(TokenConfigurationChangeItem::PerpetualDistribution(Some(
                TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                    distribution_type: RewardDistributionType::BlockBasedDistribution {
                        interval: 1000,
                        function,
                    },
                    distribution_recipient: TokenDistributionRecipient::Identity(identity),
                }),
            )));
        }
        for (_, variant) in ACTION_TAKERS_ITEMS {
            for takers in [
                AuthorizedActionTakers::NoOne,
                AuthorizedActionTakers::ContractOwner,
                AuthorizedActionTakers::MainGroup,
                AuthorizedActionTakers::Identity(identity),
                AuthorizedActionTakers::Group(u16::MAX),
            ] {
                items.push(variant(takers));
            }
        }
        for item in &items {
            assert_eq!(&encoded_and_decoded(item), item);
        }
    }

    #[test]
    fn should_encode_an_item_as_the_payload_the_hosts_send() {
        // The texts `TokenConfigChange.payloadJSON()` writes in the Swift SDK.
        assert_eq!(
            encode_change_item(&TokenConfigurationChangeItem::MaxSupply(Some(5000))).unwrap(),
            Some((0, r#"{"newMaxSupply":"5000"}"#.to_string()))
        );
        assert_eq!(
            encode_change_item(&TokenConfigurationChangeItem::Freeze(
                AuthorizedActionTakers::Group(3)
            ))
            .unwrap(),
            Some((
                TAG_FIRST_ACTION_TAKERS_ITEM + 14,
                r#"{"actionTakers":{"$type":"group","position":3}}"#.to_string()
            ))
        );
    }

    #[test]
    fn should_give_no_tag_to_an_item_that_changes_nothing() {
        assert_eq!(
            encode_change_item(&TokenConfigurationChangeItem::TokenConfigurationNoChange).unwrap(),
            None
        );
    }

    #[test]
    fn should_refuse_the_first_tag_past_the_last_item() {
        unsafe {
            let payload = cstr(r#"{"perpetualDistribution":null}"#);
            match decode_change_item(34, payload.as_ptr()) {
                Err(r) if r.code == PlatformWalletFFIResultCode::ErrorInvalidParameter => {}
                other => panic!("expected ErrorInvalidParameter for tag 34, got {other:?}"),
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
